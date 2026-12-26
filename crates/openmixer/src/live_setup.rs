//! What live stems start from (ADR 0010): the tiers this computer may run, the network factory, the
//! benchmark with its `live-bench.json` cache, and how the stored preferences map onto `om-stems`
//! types. [`crate::live_stems::LiveStems`] runs it on its own setup thread.
//!
//! - **Memory.** A running full-model session holds about 3.5 GB, the half-segment one about
//!   1.3 GB (Todo 70). Below 16 GB of memory only tiers that fit are offered; when none is hosted
//!   live stems are unavailable ("below minimum memory") instead of loading the full model.
//! - **Threads.** Live sessions use at most [`MAX_LIVE_THREADS`]: past 8 threads a run hardly gets
//!   faster but takes more cores (T8, `PROGRESS.md`).
//! - **Cache.** A tier's result is reused for the same model file, device, thread count, runtime
//!   and app version; anything else measures again.

use om_stems::{
    bench_tiers_on_device, BenchCache, BenchCancel, BenchConfig, BenchError, BenchKey, BenchResult,
    ControlledInference, Device, DeviceOutcome, DowngradePolicy, Latency, LiveStemConfig, LiveTier,
    LiveTierCatalog, ModelContract, ModelManifest, RunStop, SegmentInput, SegmentOutput, StemError,
    StemInference, TierModel, TierPolicy, TierPreference,
};
use om_ui::stems::LiveUnavailable;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const GIB: u64 = 1024 * 1024 * 1024;

/// Most threads a live session gets.
pub const MAX_LIVE_THREADS: usize = 8;

/// Memory below which the full tier is not offered. A "16 GB" computer reports about 15-15.8 GiB
/// after firmware and kernel reservations, so the line sits below that.
pub const FULL_TIER_MIN_MEMORY: u64 = 14 * GIB;

/// The tier id of htdemucs at its full segment.
pub const FULL_TIER: &str = "full";

/// Run time of one mock segment (`--mock-stems`).
pub const MOCK_DELAY: Duration = Duration::from_millis(40);

/// A network of any kind, so one factory can build ONNX sessions or the mock.
pub struct BoxedNet(pub Box<dyn StemInference>);

impl StemInference for BoxedNet {
    fn run(
        &mut self,
        input: &SegmentInput<'_>,
        output: &mut SegmentOutput,
    ) -> Result<(), StemError> {
        self.0.run(input, output)
    }

    fn stopper(&self) -> Option<Arc<dyn RunStop>> {
        self.0.stopper()
    }

    fn device_outcome(&self) -> Option<DeviceOutcome> {
        self.0.device_outcome()
    }
}

/// Builds a tier's network on exactly the device it is given (or fails). Never downloads.
pub type NetworkFactory =
    Arc<dyn Fn(&LiveTier, &ModelManifest, Device) -> Result<BoxedNet, StemError> + Send + Sync>;

/// Why live stems cannot start before anything is measured (`Ok` when they can).
pub type LiveGate = Arc<dyn Fn() -> Result<(), LiveUnavailable> + Send + Sync>;

/// The fastest playback rate among the live decks now, for the runtime check.
pub type RateSource = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Everything live stems start from. The app builds it with [`real_setup`] or [`mock_setup`];
/// tests build their own.
#[derive(Clone)]
pub struct LiveSetup {
    pub catalog: LiveTierCatalog,
    pub gate: LiveGate,
    pub network: NetworkFactory,
    /// The benchmark cache; `None` measures at every start.
    pub bench_file: Option<PathBuf>,
    /// Threads each session uses (part of the cache key).
    pub threads: u32,
    /// The inference runtime's version (part of the cache key).
    pub runtime_version: String,
    /// Total memory of this computer; `None` when unknown (every tier is offered).
    pub total_memory: Option<u64>,
    pub policy: TierPolicy,
    pub bench: BenchConfig,
    pub service: LiveStemConfig,
    pub downgrade: DowngradePolicy,
    /// How often the runtime check reads the worker's estimate.
    pub check_every: Duration,
    pub max_rate: RateSource,
}

/// The stored preferences, as `om-stems` types.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveSettings {
    pub on: bool,
    pub device: Device,
    pub tier: TierPreference,
}

impl LiveSettings {
    pub fn from_prefs(prefs: &om_ui::preferences::StemsPrefs) -> Self {
        Self {
            on: prefs.live,
            device: device_from_pref(&prefs.device),
            tier: tier_from_pref(&prefs.live_tier),
        }
    }
}

/// The device a stored name stands for: `gpu` is the platform's provider (Core ML on macOS,
/// DirectML on Windows, CUDA elsewhere); an unknown name is `auto`. A provider this build lacks
/// still parses: building on it fails and the network falls back to CPU, logged once.
pub fn device_from_pref(name: &str) -> Device {
    if name.trim().eq_ignore_ascii_case("gpu") {
        return if cfg!(target_os = "macos") {
            Device::CoreMl
        } else if cfg!(target_os = "windows") {
            Device::DirectMl
        } else {
            Device::Cuda
        };
    }
    name.parse().unwrap_or(Device::Auto)
}

/// `auto` (or empty) is automatic; anything else names a tier.
pub fn tier_from_pref(name: &str) -> TierPreference {
    match name.trim() {
        "" | om_ui::preferences::AUTOMATIC => TierPreference::Automatic,
        tier => TierPreference::Fixed(tier.to_owned()),
    }
}

/// Threads for a live session: half the cores, at most [`MAX_LIVE_THREADS`].
pub fn live_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get() / 2)
        .clamp(1, MAX_LIVE_THREADS)
}

/// Total memory from `/proc/meminfo` (Linux); `None` elsewhere or when unreadable.
pub fn total_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

/// Memory this process holds (resident), from `/proc/self/status` (Linux); `None` elsewhere or
/// when unreadable. The whole app, not live stems alone.
pub fn process_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = text.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

/// Least memory a tier needs to be offered: the full tier needs a 16 GB computer, the rest
/// (half-segment, light) fit below it.
pub fn min_memory(tier: &LiveTier) -> u64 {
    if tier.id == FULL_TIER {
        FULL_TIER_MIN_MEMORY
    } else {
        0
    }
}

/// `catalog` with every hosted tier that needs more than `total` memory turned into an empty slot.
/// Unavailable when that leaves nothing hosted that was hosted before.
pub fn fit_memory(
    catalog: &LiveTierCatalog,
    total: Option<u64>,
) -> Result<LiveTierCatalog, LiveUnavailable> {
    let Some(total) = total else {
        return Ok(catalog.clone());
    };
    let mut needed = None;
    let tiers: Vec<LiveTier> = catalog
        .tiers()
        .iter()
        .map(|tier| match &tier.model {
            TierModel::Hosted(_) if min_memory(tier) > total => {
                needed = Some(needed.unwrap_or(u64::MAX).min(min_memory(tier)));
                LiveTier {
                    model: TierModel::Unavailable("needs a computer with 16 GB of memory".into()),
                    ..tier.clone()
                }
            }
            _ => tier.clone(),
        })
        .collect();
    let fitted = LiveTierCatalog::new(tiers).map_err(|e| LiveUnavailable::Failed(e.to_string()))?;
    match needed {
        Some(_) if fitted.hosted().next().is_none() => Err(LiveUnavailable::BelowMinimumMemory {
            total_gb: total as f64 / GIB as f64,
            needed_gb: 16.0,
        }),
        _ => Ok(fitted),
    }
}

/// What the benchmark step found.
pub struct Measured {
    pub results: Vec<BenchResult>,
    /// Where the results were measured.
    pub device: DeviceOutcome,
    /// Tiers that could not be measured, with why.
    pub failures: Vec<(String, String)>,
    /// True when every result came from `live-bench.json`.
    pub cached: bool,
}

impl LiveSetup {
    fn key(&self, manifest: &ModelManifest, device: Device) -> BenchKey {
        BenchKey {
            model_sha256: manifest.sha256.clone(),
            device: String::new(),
            threads: self.threads,
            runtime_version: self.runtime_version.clone(),
            app_version: om_core::VERSION.to_owned(),
        }
        .on_device(device)
    }

    fn read_cache(&self) -> BenchCache {
        let Some(file) = &self.bench_file else {
            return BenchCache::default();
        };
        BenchCache::read(file).unwrap_or_else(|error| {
            tracing::warn!(file = %file.display(), %error, "live stems: ignoring the benchmark cache");
            BenchCache::default()
        })
    }

    /// Cached results, best tier first, when they settle the choice as a fresh benchmark would
    /// (it stops at the first tier that passes): `None` when a tier it would measure is missing.
    fn cached(&self, catalog: &LiveTierCatalog, device: Device) -> Option<Vec<BenchResult>> {
        let cache = self.read_cache();
        let mut results = Vec::new();
        for (tier, manifest) in catalog.hosted() {
            let mut hit = cache.get(&self.key(manifest, device))?.clone();
            hit.tier.clone_from(&tier.id);
            hit.rank = tier.rank;
            let done = self.policy.passes(&hit);
            results.push(hit);
            if done {
                break;
            }
        }
        (!results.is_empty()).then_some(results)
    }

    /// Benchmarks `catalog` on `device` (cached results first, unless `fresh`) and stores fresh
    /// results.
    ///
    /// # Errors
    /// [`BenchError::Cancelled`] only.
    pub fn measure(
        &self,
        catalog: &LiveTierCatalog,
        device: Device,
        preference: &TierPreference,
        cancel: &BenchCancel,
        fresh: bool,
    ) -> Result<Measured, BenchError> {
        if let Some(results) = (!fresh).then(|| self.cached(catalog, device)).flatten() {
            return Ok(Measured {
                results,
                device: DeviceOutcome::direct(device),
                failures: Vec::new(),
                cached: true,
            });
        }
        let network = Arc::clone(&self.network);
        let (outcome, used) = bench_tiers_on_device(
            catalog,
            preference,
            &self.policy,
            &self.bench,
            cancel,
            device,
            |tier, manifest, d| network(tier, manifest, d),
        )?;
        self.store(catalog, &outcome.results, used.used);
        Ok(Measured {
            results: outcome.results,
            device: used,
            failures: outcome.failures,
            cached: false,
        })
    }

    fn store(&self, catalog: &LiveTierCatalog, results: &[BenchResult], used: Device) {
        let Some(file) = &self.bench_file else {
            return;
        };
        let mut cache = self.read_cache();
        for result in results {
            if let Some((_, manifest)) = catalog.hosted().find(|(t, _)| t.id == result.tier) {
                cache.insert(self.key(manifest, used), result.clone());
            }
        }
        if let Err(error) = cache.write(file) {
            tracing::warn!(file = %file.display(), %error, "live stems: cannot save the benchmark");
        }
    }
}

/// Defaults shared by the real and the mock setup.
fn base_setup(catalog: LiveTierCatalog, gate: LiveGate, network: NetworkFactory) -> LiveSetup {
    LiveSetup {
        catalog,
        gate,
        network,
        bench_file: None,
        threads: 1,
        runtime_version: String::new(),
        total_memory: None,
        policy: TierPolicy::default(),
        bench: BenchConfig::default(),
        service: LiveStemConfig::default(),
        downgrade: DowngradePolicy::default(),
        check_every: Duration::from_secs(2),
        max_rate: Arc::new(|| 1.0),
    }
}

/// The `--mock-stems` setup: one `full` tier whose network is a [`ControlledInference`] taking
/// [`MOCK_DELAY`] per segment. No gate, no cache file, no memory rule.
pub fn mock_setup() -> LiveSetup {
    let manifest = ModelManifest {
        id: "mock-live".into(),
        url: String::new(),
        sha256: "mock".into(),
        size_bytes: 0,
        license_name: om_stems::HTDEMUCS_LICENSE_NAME.into(),
        license_text: String::new(),
        contract: Some(ModelContract::htdemucs()),
    };
    let network: NetworkFactory = Arc::new(|_, _, _| {
        let (net, _) = ControlledInference::new(Latency::Delay(MOCK_DELAY));
        Ok(BoxedNet(Box::new(net)))
    });
    let mut setup = base_setup(
        LiveTierCatalog::proposed(Some(manifest)),
        Arc::new(|| Ok(())),
        network,
    );
    setup.runtime_version = "mock".into();
    setup
}

/// The installed htdemucs model: the catalogue (`live-tiers.json` in `models`, else the proposed
/// ladder with the installed manifest as `full`), the install and licence gate, ONNX Runtime
/// sessions with `OPENMIXER_STEMS_ORT` honoured, and the cache beside the model.
pub fn real_setup(models: PathBuf, manifest: Option<ModelManifest>) -> LiveSetup {
    let catalog = read_catalog(&models, manifest.clone());
    let gate = real_gate(models.clone(), manifest);
    let mut setup = base_setup(catalog, gate, onnx_network(models.clone()));
    setup.bench_file = Some(models.join(om_stems::LIVE_BENCH_FILE));
    setup.threads = u32::try_from(live_threads()).unwrap_or(1);
    setup.runtime_version = RUNTIME_VERSION.into();
    setup.total_memory = total_memory();
    setup
}

/// The runtime part of the benchmark key (`ort` pins its ONNX Runtime).
const RUNTIME_VERSION: &str = "ort-2.0.0-rc.13";

fn read_catalog(models: &std::path::Path, manifest: Option<ModelManifest>) -> LiveTierCatalog {
    let file = models.join(om_stems::LIVE_TIERS_FILE);
    match std::fs::read_to_string(&file) {
        Ok(text) => match LiveTierCatalog::from_json(&text) {
            Ok(catalog) => return catalog,
            Err(error) => {
                tracing::warn!(file = %file.display(), %error, "live stems: ignoring the tier catalogue");
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(file = %file.display(), %error, "live stems: cannot read the tier catalogue");
        }
    }
    LiveTierCatalog::proposed(manifest)
}

/// No ONNX build, no manifest, licence not accepted or the file not installed, in that order.
fn real_gate(models: PathBuf, manifest: Option<ModelManifest>) -> LiveGate {
    Arc::new(move || {
        if !cfg!(feature = "onnx") {
            return Err(LiveUnavailable::NoOnnxBuild);
        }
        let Some(manifest) = &manifest else {
            return Err(LiveUnavailable::ModelNotInstalled(
                "no model manifest".into(),
            ));
        };
        let weights = om_stems::WeightManager::new(
            models.clone(),
            Box::new(om_stems::UrlDownloader::default()),
        );
        if weights.is_installed(manifest) {
            Ok(())
        } else if weights.has_accepted_licence(manifest) {
            Err(LiveUnavailable::ModelNotInstalled(String::new()))
        } else {
            Err(LiveUnavailable::LicenceNotAccepted)
        }
    })
}

#[cfg(feature = "onnx")]
fn onnx_network(models: PathBuf) -> NetworkFactory {
    use om_stems::{effective_ort_options, OrtInference, OrtOptions, UrlDownloader, WeightManager};
    Arc::new(move |tier, manifest, device| {
        let weights = WeightManager::new(models.clone(), Box::new(UrlDownloader::default()));
        if !weights.is_installed(manifest) {
            return Err(StemError::Invalid(format!(
                "live tier {} is not installed",
                tier.id
            )));
        }
        // `OPENMIXER_STEMS_ORT` overrides session options (debugging, memory measurement).
        let options = effective_ort_options(OrtOptions {
            threads: Some(live_threads()),
            ..OrtOptions::default()
        });
        let net = OrtInference::load_with(
            &weights.model_file(manifest),
            manifest.contract_or_default(),
            &options,
            device,
        )?;
        Ok(BoxedNet(Box::new(net)))
    })
}

#[cfg(not(feature = "onnx"))]
fn onnx_network(_models: PathBuf) -> NetworkFactory {
    Arc::new(|_, _, _| {
        Err(StemError::Invalid(
            "this build has no ONNX runtime (the onnx feature is off)".into(),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str) -> ModelManifest {
        ModelManifest {
            id: id.into(),
            ..ModelManifest::htdemucs("https://example.invalid/m.onnx", &"ab".repeat(32), 1)
        }
    }

    fn two_tiers() -> LiveTierCatalog {
        LiveTierCatalog::new(vec![
            LiveTier {
                id: FULL_TIER.into(),
                rank: 3,
                model: TierModel::Hosted(Box::new(manifest("full.onnx"))),
            },
            LiveTier {
                id: "short-segment".into(),
                rank: 2,
                model: TierModel::Hosted(Box::new(manifest("short.onnx"))),
            },
        ])
        .expect("catalogue")
    }

    #[test]
    fn device_and_tier_names_map_to_om_stems_types() {
        assert_eq!(device_from_pref("auto"), Device::Auto);
        assert_eq!(device_from_pref("cpu"), Device::Cpu);
        assert_eq!(device_from_pref("CUDA"), Device::Cuda);
        assert_eq!(device_from_pref("nonsense"), Device::Auto);
        let gpu = device_from_pref("gpu");
        assert!(gpu.cargo_feature().is_some(), "gpu names a provider: {gpu}");
        // Only a CUDA build on Linux registers it; otherwise building on it falls back to CPU.
        assert_eq!(gpu.check_supported().is_ok(), gpu.is_wired());
        for name in om_ui::preferences::STEM_DEVICES {
            let device = device_from_pref(name);
            assert!(name == "auto" || device != Device::Auto, "{name} parses");
        }
        assert_eq!(tier_from_pref("auto"), TierPreference::Automatic);
        assert_eq!(
            tier_from_pref("short-segment"),
            TierPreference::Fixed("short-segment".into())
        );
    }

    #[test]
    fn live_threads_are_capped_at_eight() {
        assert!((1..=MAX_LIVE_THREADS).contains(&live_threads()));
    }

    #[test]
    fn below_sixteen_gigabytes_the_full_tier_is_not_offered() {
        let catalog = two_tiers();
        let small = fit_memory(&catalog, Some(8 * GIB)).expect("the half tier fits");
        let hosted: Vec<&str> = small.hosted().map(|(t, _)| t.id.as_str()).collect();
        assert_eq!(hosted, ["short-segment"]);
        let big = fit_memory(&catalog, Some(32 * GIB)).expect("both fit");
        assert_eq!(big.hosted().count(), 2);
        assert_eq!(fit_memory(&catalog, None).expect("unknown"), catalog);
        // A "16 GB" computer reports a little under 16 GiB and still gets the full tier.
        assert_eq!(
            fit_memory(&catalog, Some(15 * GIB + GIB / 2))
                .expect("fits")
                .hosted()
                .count(),
            2
        );
    }

    #[test]
    fn with_only_the_full_tier_hosted_a_small_computer_is_below_minimum_memory() {
        let catalog = LiveTierCatalog::proposed(Some(manifest("htdemucs.onnx")));
        match fit_memory(&catalog, Some(8 * GIB)) {
            Err(LiveUnavailable::BelowMinimumMemory {
                total_gb,
                needed_gb,
            }) => {
                assert!((total_gb - 8.0).abs() < 1e-9);
                assert!((needed_gb - 16.0).abs() < 1e-9);
            }
            other => panic!("expected below minimum memory, got {other:?}"),
        }
        let nothing = LiveTierCatalog::proposed(None);
        assert!(
            fit_memory(&nothing, Some(GIB)).is_ok(),
            "nothing hosted is not a memory problem"
        );
    }

    #[test]
    fn the_gate_without_onnx_or_a_manifest_says_why() {
        let dir = tempfile::tempdir().expect("dir");
        let gate = real_gate(dir.path().to_path_buf(), None);
        let want = if cfg!(feature = "onnx") {
            LiveUnavailable::ModelNotInstalled("no model manifest".into())
        } else {
            LiveUnavailable::NoOnnxBuild
        };
        assert_eq!(gate(), Err(want));
        if cfg!(feature = "onnx") {
            let gate = real_gate(dir.path().to_path_buf(), Some(manifest("htdemucs.onnx")));
            assert_eq!(gate(), Err(LiveUnavailable::LicenceNotAccepted));
        }
    }
}
