//! Live stem separation: one worker thread separates segments of every registered deck's track
//! just ahead of where the deck's decoder reads, and writes them into the deck's [`StemWindow`].
//!
//! - **Threads.** The control thread registers decks ([`LiveStemService::register`]); the worker
//!   owns the network and serves every deck earliest deadline first (one network serialises the
//!   decks); a watcher thread, when the network can stop a run, stops runs that went stale. The
//!   decoder and audio threads only ever touch their window.
//! - **Scheduling.** Each deck's decoder publishes its want frame, rate and direction, and the
//!   frames an active loop plays from its prefetch slot. The worker plans per deck which segments
//!   to keep and which to separate (`scheduler.rs`), picks the job with the earliest deadline
//!   across decks, and writes it to the window without evicting what the plan keeps.
//! - **Stale runs.** A run whose segment the reader can no longer use (a seek, an unregister) is
//!   stopped where the network allows it, and its result is dropped in any case.
//! - **Degrading.** A network that cannot be built leaves the service
//!   [`LiveServiceState::Unavailable`]; a failing segment is retried a few times and then left to
//!   the reader's fallback. Nothing here panics on bad input.
//! - **Tiers.** A start-up benchmark (`bench.rs`) times one segment per hosted tier
//!   (`catalog.rs`, cached in `bench_cache.rs`); a pure policy (`tier.rs`) picks the tier, and a
//!   runtime check (`downgrade.rs`) steps down when the measured estimate cannot keep up.
//! - **Device.** The network is built on the chosen [`Device`], on CPU when that fails (logged
//!   once, reported by [`LiveStemService::device`]). Changing the device rebuilds the network on
//!   the worker and keeps the decks; the benchmark is keyed by device, so it runs again.
//! - **Memory.** A running ONNX session holds gigabytes (`PROGRESS.md`, Todo 59). After
//!   [`LiveStemConfig::sleep_after`] with nothing to separate (no deck, or every window holding
//!   what its deck needs) the worker drops the network and the service is
//!   [`LiveServiceState::Asleep`]; the next segment a deck needs builds it again.

mod bench;
mod bench_cache;
mod catalog;
mod downgrade;
mod output;
mod scheduler;
mod shared;
mod testing;
mod tier;
mod watch;
mod worker;

pub use bench::{
    bench_signal, bench_tiers, bench_tiers_on_device, benchmark, benchmark_on_device, BenchCancel,
    BenchConfig, BenchError, BenchMeasure, TierBenchOutcome,
};
pub use bench_cache::{BenchCache, BenchCacheError, BenchKey, LIVE_BENCH_FILE, LIVE_BENCH_FORMAT};
pub use catalog::{
    CatalogError, LiveTier, LiveTierCatalog, TierModel, LIVE_TIERS_FILE, LIVE_TIERS_FORMAT,
    UNHOSTED,
};
pub use downgrade::{
    DowngradeDecision, DowngradeMonitor, DowngradePolicy, DowngradeReason, LoadCheck,
};
pub use testing::{ControlledInference, InferenceControl, Latency, MemorySource, DEFAULT_GAINS};
pub use tier::{
    offered_tiers, select_tier, BenchResult, PickSource, TierPick, TierPolicy, TierPreference,
    TierSelection, TierUnavailable,
};

use crate::contract::ModelContract;
use crate::device::{Device, DeviceOutcome};
use crate::pipeline::StemInference;
use crate::segment::{RandomAccessSource, SegmentGrid as ModelGrid, SegmentInputReader};
use crate::separator::StemError;
use om_core::sync::LockExt;
use om_engine::deck::{
    SegmentGrid, SourceError, SourceReader, StemWake, StemWindow, StemWindowError, MAX_SEGMENT,
};
use shared::{DeckLink, NewDeck, Shared};
use std::path::Path;
use std::sync::atomic::Ordering::{Relaxed, Release};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// How the worker runs. The defaults follow the design: four window slots per deck (owner's
/// proposed default), two retries, a 100 ms prediction margin and a 20 ms idle wait; the network
/// is dropped after 30 s with nothing to separate.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveStemConfig {
    /// Window slots per deck (each a whole segment of six floats per file frame).
    pub slots: usize,
    /// Extra runs a failed segment gets before the reader is left on its fallback there.
    pub max_retries: u32,
    /// Added to the run-time estimate when predicting where the playhead will be.
    pub predict_margin: Duration,
    /// Run-time estimate before the first run is measured.
    pub initial_estimate: Duration,
    /// A run-time estimate that never changes (tests); `None` measures it.
    pub fixed_estimate: Option<Duration>,
    /// Longest the worker sleeps without a wake-up (a lost wake-up costs at most this).
    pub idle_wait: Duration,
    /// Drops the network after this long with nothing to separate, so a service that no playing
    /// deck uses holds no model memory; the next segment a deck needs builds it again (about
    /// 0.5 s more for the full htdemucs model). `None` keeps the network. Only a service that can
    /// build its network again ([`LiveStemService::start_on`]) sleeps.
    pub sleep_after: Option<Duration>,
}

impl Default for LiveStemConfig {
    fn default() -> Self {
        Self {
            slots: 4,
            max_retries: 2,
            predict_margin: Duration::from_millis(100),
            initial_estimate: Duration::ZERO,
            fixed_estimate: None,
            idle_wait: Duration::from_millis(20),
            sleep_after: Some(Duration::from_secs(30)),
        }
    }
}

/// Whether the service can separate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveServiceState {
    /// The worker is building the network.
    Starting,
    Ready,
    /// The network was dropped after [`LiveStemConfig::sleep_after`] with nothing to separate. A
    /// registration, or a deck needing a segment, builds it again ([`Self::Starting`] meanwhile).
    Asleep,
    /// No network (missing or broken model, a failed load) or the worker stopped. Decks keep
    /// playing their fallback; the text says why.
    Unavailable(String),
}

/// Counters since the service started.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveServiceStats {
    /// Decks registered and alive.
    pub decks: usize,
    /// Segments written to a window.
    pub separated: u64,
    /// Runs that failed (every retry counts).
    pub failed_runs: u64,
    /// Segments given up after their retries.
    pub abandoned: u64,
    /// Runs stopped early because their segment went stale.
    pub stopped_runs: u64,
    /// Finished runs dropped because their segment went stale.
    pub dropped: u64,
    /// The run time the worker predicts with, in milliseconds.
    pub estimate_ms: f64,
    pub last_error: Option<String>,
}

/// Names a registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiveDeckId(u64);

/// A registered deck: attach `window` to the deck (`Deck::load_live_stems`, or
/// `DjEngine::register_live_stem_set` and `Command::LoadStems`).
#[derive(Clone)]
pub struct LiveStemDeck {
    pub id: LiveDeckId,
    pub window: Arc<StemWindow>,
}

#[derive(Debug, thiserror::Error)]
pub enum LiveStemError {
    #[error("live stems are unavailable: {0}")]
    Unavailable(String),
    #[error("live stems: cannot open the track: {0}")]
    Open(#[from] SourceError),
    #[error("live stems: {0}")]
    Input(#[from] StemError),
    #[error("live stems: {0}")]
    Window(#[from] StemWindowError),
}

/// The live separation worker. Dropping it stops the worker; windows it served keep what they
/// hold, and their decks fall back to the mix for anything else.
pub struct LiveStemService {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    /// False when started with a one-shot factory ([`Self::start`]).
    rebuildable: bool,
}

impl LiveStemService {
    /// Starts the worker, which builds the network with `factory` on its own thread. Until that
    /// returns the service is [`LiveServiceState::Starting`]; a failed or panicking factory, or a
    /// contract the segment code refuses, leaves it [`LiveServiceState::Unavailable`].
    ///
    /// The network is taken to run on CPU (unless it reports otherwise through
    /// [`StemInference::device_outcome`]), and it cannot be rebuilt: [`Self::set_device`] refuses
    /// and the service never sleeps. [`Self::start_on`] takes a device and a factory that can
    /// build again.
    pub fn start<I, F>(factory: F, contract: ModelContract, config: LiveStemConfig) -> Self
    where
        I: StemInference + 'static,
        F: FnOnce() -> Result<I, StemError> + Send + 'static,
    {
        let mut once = Some(factory);
        let factory = move |_: Device| match once.take() {
            Some(build) => build(),
            None => Err(StemError::Invalid(
                "this network cannot be built again".into(),
            )),
        };
        Self::spawn(Device::Cpu, factory, contract, config, false)
    }

    /// Starts the worker on `device`. `factory` builds a network on exactly the device it is
    /// given, or fails; when a device other than CPU fails the worker builds on CPU instead and
    /// logs it once ([`open_on_device`](crate::open_on_device)). [`Self::device`] says where the network runs.
    ///
    /// The factory is called again after each [`Self::set_device`]. A factory that falls back on
    /// its own (`OrtInference::load`) is fine too: its own [`DeviceOutcome`] is reported.
    pub fn start_on<I, F>(
        device: Device,
        factory: F,
        contract: ModelContract,
        config: LiveStemConfig,
    ) -> Self
    where
        I: StemInference + 'static,
        F: FnMut(Device) -> Result<I, StemError> + Send + 'static,
    {
        Self::spawn(device, factory, contract, config, true)
    }

    /// Starts the worker; a network that cannot be built again (`rebuildable` false) never
    /// sleeps.
    fn spawn<I, F>(
        device: Device,
        factory: F,
        contract: ModelContract,
        config: LiveStemConfig,
        rebuildable: bool,
    ) -> Self
    where
        I: StemInference + 'static,
        F: FnMut(Device) -> Result<I, StemError> + Send + 'static,
    {
        let shared = Arc::new(Shared::new(contract, config, device, rebuildable));
        let for_worker = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("openmixer-live-stems".into())
            .spawn(move || worker::run(&for_worker, factory));
        let worker = match worker {
            Ok(handle) => Some(handle),
            Err(e) => {
                shared.set_state(LiveServiceState::Unavailable(format!(
                    "cannot start the worker thread: {e}"
                )));
                None
            }
        };
        Self {
            shared,
            worker,
            rebuildable,
        }
    }

    /// Where the network runs (while asleep, where it ran last); `None` while it is being built
    /// or when it could not be.
    pub fn device(&self) -> Option<DeviceOutcome> {
        self.shared.device.lock_unpoisoned().outcome.clone()
    }

    /// Moves separation to `device`: the run in progress is stopped where the network allows (else
    /// it finishes first), then the worker drops its network and builds one on `device` (CPU when
    /// that fails); the service is [`LiveServiceState::Starting`] meanwhile. Registered decks stay registered and keep what
    /// their windows hold. A cached benchmark no longer applies: its [`BenchKey::device`] is the
    /// old device, so the caller measures again for the new [`Self::device`]
    /// ([`bench_tiers_on_device`]). Asking for the device already set does nothing.
    ///
    /// # Errors
    /// [`LiveStemError::Unavailable`] when the service was [`Self::start`]ed (its network cannot
    /// be built again) or cannot separate at all.
    pub fn set_device(&self, device: Device) -> Result<(), LiveStemError> {
        if !self.rebuildable {
            return Err(LiveStemError::Unavailable(
                "this service was started without a device factory".into(),
            ));
        }
        self.check_available()?;
        let mut slot = self.shared.device.lock_unpoisoned();
        if slot.wanted == device {
            return Ok(());
        }
        slot.wanted = device;
        slot.demoted = None;
        self.shared.reload.store(true, Release);
        drop(slot);
        self.shared.wake.notify();
        Ok(())
    }

    pub fn state(&self) -> LiveServiceState {
        self.shared.state()
    }

    pub fn stats(&self) -> LiveServiceStats {
        self.shared.stats()
    }

    /// The wake-up every window of this service shares.
    pub fn wake(&self) -> &Arc<StemWake> {
        &self.shared.wake
    }

    /// Opens `track` for the worker and builds the window a deck attaches. Control thread: it
    /// probes the file and allocates the window (`slots` whole segments).
    ///
    /// # Errors
    /// [`LiveStemError::Unavailable`] when the service cannot separate, or why the track or its
    /// rate cannot be used.
    pub fn register(&self, track: &Path) -> Result<LiveStemDeck, LiveStemError> {
        self.check_available()?;
        self.register_source(Box::new(SourceReader::open(track)?))
    }

    /// [`Self::register`] for any random-access stereo source (tests, an in-memory track).
    pub fn register_source(
        &self,
        source: Box<dyn RandomAccessSource + Send>,
    ) -> Result<LiveStemDeck, LiveStemError> {
        self.check_available()?;
        let contract = &self.shared.contract;
        let input = SegmentInputReader::new(contract, &*source)?;
        let file_rate = whole_rate(source.sample_rate())?;
        let model = ModelGrid::new(contract);
        let grid = SegmentGrid::new(model.len, model.hop, contract.sample_rate, file_rate)?;
        let window = StemWindow::new(
            grid,
            self.shared.config.slots,
            Arc::clone(&self.shared.wake),
        )?;
        let segments = u32::try_from(input.segment_count())
            .unwrap_or(u32::MAX)
            .min(MAX_SEGMENT);
        let id = self.shared.next_id.fetch_add(1, Relaxed);
        let link = Arc::new(DeckLink::new(id, Arc::new(window), segments));
        let deck = NewDeck {
            link: Arc::clone(&link),
            resampler: output::resampler_for(contract.sample_rate, file_rate)?,
            file_frames: source.total_frames(),
            source,
            input,
        };
        self.shared.links.lock_unpoisoned().push(Arc::clone(&link));
        self.shared.inbox.lock_unpoisoned().push(deck);
        self.shared.wake.notify();
        Ok(LiveStemDeck {
            id: LiveDeckId(id),
            window: Arc::clone(&link.window),
        })
    }

    /// Stops serving a deck; a run for it in progress is stopped where possible and its result
    /// dropped. A deck that loads another track closes its window, which does the same. Unknown
    /// ids are ignored.
    pub fn unregister(&self, id: LiveDeckId) {
        let mut links = self.shared.links.lock_unpoisoned();
        if let Some(i) = links.iter().position(|l| l.id == id.0) {
            links.remove(i).cancel();
            self.shared.wake.notify();
        }
    }

    fn check_available(&self) -> Result<(), LiveStemError> {
        match self.state() {
            LiveServiceState::Unavailable(why) => Err(LiveStemError::Unavailable(why)),
            _ => Ok(()),
        }
    }
}

impl Drop for LiveStemService {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Release);
        self.shared.wake.notify();
        self.shared.flight.cond.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// The source's rate as whole Hz, which the window's grid needs.
fn whole_rate(rate: f64) -> Result<u32, StemError> {
    let rounded = rate.round();
    if !(1.0..=f64::from(u32::MAX)).contains(&rounded) || (rate - rounded).abs() > 1e-6 {
        return Err(StemError::Invalid(format!(
            "live stems need a whole sample rate, not {rate} Hz"
        )));
    }
    Ok(rounded as u32)
}
