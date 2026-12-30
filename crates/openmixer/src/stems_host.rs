//! The app's [`StemHost`]: the model installer (licence answer and verified download), the stem
//! service, live stems ([`LiveStems`], ADR 0010), and the mock that stands in for an installed
//! model when `--mock-stems` is given (offline: `MockSeparator`; live: a `ControlledInference`
//! with a short fixed delay).
//!
//! The model folder and the stem cache sit beside the library file (`models/`, `stems/`). The
//! manifest is `models/htdemucs.manifest.json`; without it the model is "not installed" and the
//! page says why. The service is created on first use, once the model is installed (or with the
//! mock), so an install made in the window takes effect without a restart. Live stems start with
//! [`StemsHost::start_live`] and pick up an install by themselves. Offline jobs wait while a deck
//! separates live (`crate::offline_hold`). Nothing here downloads outside the installer.

use crate::composition::{
    installed_separator, separator_id, STEM_MANIFEST_FILE, STEM_SEPARATOR_VERSION,
};
use crate::error::AppError;
use crate::live_setup::{mock_setup, real_setup, LiveSettings, LiveSetup, RateSource};
use crate::live_stems::LiveStems;
use crate::offline_hold::{HeldSeparator, HoldCheck};
use om_core::jobs::JobHandle;
use om_stems::{
    clear_stem_cache, InstallState, LazySeparator, MockSeparator, ModelGate, ModelInstaller,
    ModelManifest, StemCache, StemError, StemRequest, StemSeparator, StemService,
    StemServiceConfig, UrlDownloader, WeightManager, HTDEMUCS_LICENSE_NAME, HTDEMUCS_LICENSE_TEXT,
};
use om_ui::settings::{SettingsError, SettingsResult};
use om_ui::stems::{
    ClearTask, LiveStemProvider, LiveStemsState, LiveUnavailable, ModelState, StemHost, StemJob,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Name of the stem cache folder beside the library file.
const CACHE_DIR: &str = "stems";
/// Name of the model folder beside the library file.
const MODEL_DIR: &str = "models";

/// Where the bundled manifest sits inside the installed app relative to the executable: Tauri
/// resources on Linux (`/usr/lib/OpenMixer/models/`, also `../Resources` on macOS) or beside the
/// exe on Windows. A source build can point `OPENMIXER_STEMS_MANIFEST` at one instead.
pub(crate) fn bundled_manifest_candidates(exe_dir: &Path, target_os: &str) -> Vec<PathBuf> {
    match target_os {
        "linux" => vec![
            exe_dir
                .join("../lib/OpenMixer/models")
                .join(STEM_MANIFEST_FILE),
            exe_dir.join("../lib/OpenMixer").join(STEM_MANIFEST_FILE),
        ],
        "macos" => vec![
            exe_dir.join("../Resources/models").join(STEM_MANIFEST_FILE),
            exe_dir.join("../Resources").join(STEM_MANIFEST_FILE),
        ],
        "windows" => vec![
            exe_dir.join("models").join(STEM_MANIFEST_FILE),
            exe_dir.join(STEM_MANIFEST_FILE),
        ],
        _ => Vec::new(),
    }
}

pub struct StemsHost {
    mock: bool,
    library_path: String,
    /// `None` for an in-memory library: no model folder, no cache.
    folder: Option<PathBuf>,
    /// Why there is no installer (no manifest, unreadable manifest, no folder).
    problem: String,
    installer: Option<ModelInstaller>,
    manifest: Option<ModelManifest>,
    service: Option<Arc<StemService>>,
    max_cache_bytes: Option<u64>,
    auto_prepare: bool,
    /// Every job handed out; cancelled by `clear_cache`.
    jobs: Vec<JobHandle>,
    live: LiveStems,
    live_settings: LiveSettings,
}

impl StemsHost {
    /// Reads the manifest (unless `mock`) and sets up the installer. `max_cache_bytes` is the cap
    /// from the preferences (`None` for none); `auto_prepare` the preference of the same name.
    pub fn new(
        mock: bool,
        library_path: String,
        max_cache_bytes: Option<u64>,
        auto_prepare: bool,
    ) -> Self {
        let folder = (library_path != om_ui::library::MEMORY_PATH)
            .then(|| {
                Path::new(&library_path)
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default()
            })
            .filter(|folder| !folder.as_os_str().is_empty());
        let mut host = Self {
            mock,
            library_path,
            folder,
            problem: String::new(),
            installer: None,
            manifest: None,
            service: None,
            max_cache_bytes,
            auto_prepare,
            jobs: Vec::new(),
            live: LiveStems::new(mock_setup()),
            live_settings: LiveSettings::from_prefs(&om_ui::preferences::StemsPrefs::default()),
        };
        if !mock {
            host.read_manifest();
            host.live = LiveStems::new(host.live_setup());
        }
        host
    }

    /// Reads the manifest beside the library (or inside the installed app) and sets up the
    /// installer, or says why not.
    fn read_manifest(&mut self) {
        let Some(folder) = self.folder.clone() else {
            self.problem = "the library is in memory".into();
            return;
        };
        let models = folder.join(MODEL_DIR);
        let mut candidates = Vec::new();
        if let Some(path) = std::env::var_os("OPENMIXER_STEMS_MANIFEST").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(path));
        }
        candidates.push(models.join(STEM_MANIFEST_FILE));
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.extend(bundled_manifest_candidates(dir, std::env::consts::OS));
            }
        }
        let Some(manifest_path) = candidates.into_iter().find(|path| path.is_file()) else {
            self.problem = format!(
                "no model manifest at {}",
                models.join(STEM_MANIFEST_FILE).display()
            );
            return;
        };
        match std::fs::read_to_string(&manifest_path)
            .map_err(|e| e.to_string())
            .and_then(|json| ModelManifest::from_json(&json).map_err(|e| e.to_string()))
        {
            Ok(manifest) => {
                self.installer = Some(ModelInstaller::new(
                    manifest.clone(),
                    models,
                    Box::new(UrlDownloader::default()),
                ));
                self.manifest = Some(manifest);
            }
            Err(error) => self.problem = format!("the model manifest is unreadable: {error}"),
        }
    }

    /// The installed model's live setup; without a manifest the gate gives the installer's reason.
    fn live_setup(&self) -> LiveSetup {
        let models = self.folder.clone().unwrap_or_default().join(MODEL_DIR);
        let mut setup = real_setup(models, self.manifest.clone());
        if self.manifest.is_none() {
            let problem = self.problem.clone();
            setup.gate = std::sync::Arc::new(move || {
                if cfg!(feature = "onnx") {
                    Err(LiveUnavailable::ModelNotInstalled(problem.clone()))
                } else {
                    Err(LiveUnavailable::NoOnnxBuild)
                }
            });
        }
        setup
    }

    /// Replaces the live setup (tests: a controlled network, a cache file, a memory size). Call
    /// before [`Self::start_live`].
    pub fn with_live_setup(mut self, setup: LiveSetup) -> Self {
        self.live.stop();
        self.live = LiveStems::new(setup);
        self
    }

    /// Applies the live stems settings: on starts the benchmark and the worker on a setup thread,
    /// off stops them. `rates` gives the fastest live deck's playback rate for the runtime check.
    pub fn start_live(&mut self, settings: LiveSettings, rates: Option<RateSource>) {
        if let Some(rates) = rates {
            self.live.set_rate_source(rates);
        }
        self.live_settings = settings.clone();
        self.live.apply(settings);
    }

    /// Live stems as the track loader uses them.
    pub fn live_provider(&self) -> Arc<dyn LiveStemProvider> {
        Arc::new(self.live.clone())
    }

    /// The live stems handle (the offline hold, tests).
    pub fn live(&self) -> &LiveStems {
        &self.live
    }

    /// The service, when the model is ready now (installed, or the mock). Creates it on first use.
    pub fn service_if_ready(&mut self) -> Result<Option<Arc<StemService>>, AppError> {
        if !matches!(
            self.model_state(),
            ModelState::Installed(_) | ModelState::Preparing
        ) {
            return Ok(None);
        }
        self.ensure_service().map(Some)
    }

    fn ensure_service(&mut self) -> Result<Arc<StemService>, AppError> {
        if let Some(service) = &self.service {
            return Ok(Arc::clone(service));
        }
        let folder = self
            .folder
            .clone()
            .ok_or_else(|| AppError::Stems("the library is in memory".into()))?;
        let live = self.live.clone();
        let hold: HoldCheck = Arc::new(move || live.holds_offline());
        let (inner, gate) = if self.mock {
            (
                Arc::new(MockSeparator::new()) as Arc<dyn StemSeparator>,
                None,
            )
        } else {
            let manifest = self
                .manifest
                .clone()
                .ok_or_else(|| AppError::Stems(self.problem.clone()))?;
            // The ONNX session is large and slow to build, so it is built by the first job on the
            // worker thread, not here on the UI thread. Until then the model reads as preparing.
            // It is dropped when the queue runs empty and built again by the next job.
            let native_rate = f64::from(manifest.contract_or_default().sample_rate);
            let model_dir = folder.join(MODEL_DIR);
            let load_manifest = manifest.clone();
            let pause = Arc::clone(&hold);
            let lazy = LazySeparator::new(
                separator_id(Some(&manifest)),
                STEM_SEPARATOR_VERSION,
                native_rate,
                Box::new(move || {
                    let weights =
                        WeightManager::new(model_dir.clone(), Box::new(UrlDownloader::default()));
                    installed_separator(&weights, &load_manifest, Arc::clone(&pause))
                        .map_err(|e| StemError::Inference(e.to_string()))?
                        .ok_or_else(|| StemError::Inference("the stem model is not ready".into()))
                }),
            );
            let weights =
                WeightManager::new(folder.join(MODEL_DIR), Box::new(UrlDownloader::default()));
            (
                Arc::new(lazy) as Arc<dyn StemSeparator>,
                Some(ModelGate::new(manifest, weights)),
            )
        };
        let separator: Arc<dyn StemSeparator> = Arc::new(HeldSeparator::new(inner, hold));
        let service = Arc::new(
            StemService::new(StemServiceConfig {
                separator,
                cache_root: folder.join(CACHE_DIR),
                library_path: self.library_path.clone(),
                max_cache_bytes: self.max_cache_bytes,
                gate,
            })
            .map_err(|e| AppError::Stems(e.to_string()))?,
        );
        self.service = Some(Arc::clone(&service));
        Ok(service)
    }

    /// The stem cache root beside the library file; `None` for an in-memory library.
    pub fn cache_root(&self) -> Option<PathBuf> {
        self.folder.as_ref().map(|folder| folder.join(CACHE_DIR))
    }
}

impl StemHost for StemsHost {
    fn model_state(&self) -> ModelState {
        if self.mock {
            return ModelState::Installed(STEM_SEPARATOR_VERSION);
        }
        let Some(installer) = &self.installer else {
            return ModelState::NotInstalled(self.problem.clone());
        };
        match installer.state() {
            InstallState::Installed if cfg!(feature = "onnx") => match &self.service {
                Some(service) if !service.model_loaded() => ModelState::Preparing,
                _ => ModelState::Installed(STEM_SEPARATOR_VERSION),
            },
            InstallState::Installed => ModelState::NotInstalled(
                "this build has no ONNX runtime (the onnx feature is off)".into(),
            ),
            InstallState::Downloading(fraction) => ModelState::Downloading(fraction),
            InstallState::LicenceNotAccepted => ModelState::LicenceNotAccepted,
            InstallState::NotInstalled => ModelState::NotInstalled(String::new()),
            InstallState::Failed(message) => ModelState::Failed(message),
        }
    }

    fn licence(&self) -> Option<(String, String)> {
        if self.mock {
            return Some((HTDEMUCS_LICENSE_NAME.into(), HTDEMUCS_LICENSE_TEXT.into()));
        }
        self.manifest
            .as_ref()
            .map(|m| (m.license_name.clone(), m.license_text.clone()))
    }

    fn accept_and_download(&mut self) -> SettingsResult<()> {
        if self.mock {
            return Ok(());
        }
        let state = self.model_state();
        match (&self.installer, state) {
            (_, ModelState::Installed(_) | ModelState::Preparing) => Ok(()),
            (Some(installer), _) if cfg!(feature = "onnx") => {
                // The button is the acceptance: the installer's job asks the licence gate with it.
                installer.install(true);
                Ok(())
            }
            (_, state) => Err(SettingsError::StemsNotReady(state.line())),
        }
    }

    fn cancel_download(&mut self) {
        if let Some(installer) = &self.installer {
            installer.cancel();
        }
    }

    fn separator(&self) -> (String, i32) {
        if self.mock {
            let mock = MockSeparator::new();
            return (
                om_stems::StemSeparator::id(&mock).to_owned(),
                om_stems::StemSeparator::version(&mock),
            );
        }
        (separator_id(self.manifest.as_ref()), STEM_SEPARATOR_VERSION)
    }

    fn cache_bytes(&self) -> u64 {
        self.cache_root()
            .and_then(|root| StemCache::open_no_sweep(root).ok())
            .and_then(|cache| cache.total_bytes().ok())
            .unwrap_or(0)
    }

    fn clear_cache(&mut self) -> SettingsResult<usize> {
        self.clear_cache_task()?()
    }

    fn clear_cache_task(&mut self) -> SettingsResult<ClearTask> {
        for job in self.jobs.iter().filter(|job| !job.is_finished()) {
            job.cancel();
        }
        let (root, library) = (self.cache_root(), self.library_path.clone());
        Ok(Box::new(move || match root {
            Some(root) => {
                clear_stem_cache(&root, &library).map_err(|e| SettingsError::Stems(Box::new(e)))
            }
            None => Ok(0),
        }))
    }

    fn set_max_cache_bytes(&mut self, bytes: u64) {
        let cap = (bytes > 0).then_some(bytes);
        self.max_cache_bytes = cap;
        if let Some(service) = &self.service {
            service.set_max_cache_bytes(cap);
        }
    }

    fn auto_prepare(&self) -> bool {
        self.auto_prepare
    }

    fn set_auto_prepare(&mut self, on: bool) {
        self.auto_prepare = on;
    }

    fn submit(&mut self, job: StemJob) -> SettingsResult<JobHandle> {
        let state = self.model_state();
        if !state.ready() {
            return Err(SettingsError::StemsNotReady(state.line()));
        }
        let service = self
            .ensure_service()
            .map_err(|e| SettingsError::Stems(Box::new(e)))?;
        let handle = service.submit(StemRequest {
            track_id: job.track_id,
            path: job.path,
            content_hash: job.content_hash,
        });
        self.jobs.retain(|job| !job.is_finished());
        self.jobs.push(handle.clone());
        Ok(handle)
    }

    fn live_state(&self) -> LiveStemsState {
        self.live.state()
    }

    fn set_live(&mut self, on: bool) {
        self.live_settings.on = on;
        self.live.apply(self.live_settings.clone());
    }

    fn set_live_device(&mut self, device: &str) {
        self.live_settings.device = crate::live_setup::device_from_pref(device);
        self.live.apply(self.live_settings.clone());
    }

    fn set_live_tier(&mut self, tier: &str) {
        self.live_settings.tier = crate::live_setup::tier_from_pref(tier);
        self.live.apply(self.live_settings.clone());
    }

    fn live_tiers(&self) -> Vec<String> {
        self.live.offered_tiers()
    }

    fn retest_live(&mut self) {
        self.live.remeasure();
    }

    fn memory_in_use(&self) -> Option<u64> {
        crate::live_setup::process_memory()
    }
}

impl Drop for StemsHost {
    /// Live separation stops with the host (the loader's handle then reads as off).
    fn drop(&mut self) {
        self.live.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library_in(dir: &Path) -> String {
        dir.join("db")
            .join("library.db")
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn bundled_manifest_paths_cover_every_installer_layout() {
        let exe = Path::new("/opt/app/bin");
        let linux = bundled_manifest_candidates(exe, "linux");
        assert_eq!(
            linux[0],
            PathBuf::from(format!(
                "/opt/app/bin/../lib/OpenMixer/models/{STEM_MANIFEST_FILE}"
            ))
        );
        let mac = bundled_manifest_candidates(
            Path::new("/Applications/OpenMixer.app/Contents/MacOS"),
            "macos",
        );
        assert_eq!(
            mac[0],
            PathBuf::from(format!(
                "/Applications/OpenMixer.app/Contents/MacOS/../Resources/models/{STEM_MANIFEST_FILE}"
            ))
        );
        let win = bundled_manifest_candidates(exe, "windows");
        assert_eq!(
            win[0],
            PathBuf::from(format!("/opt/app/bin/models/{STEM_MANIFEST_FILE}"))
        );
    }

    #[test]
    fn without_a_manifest_the_model_is_not_installed_and_says_where() {
        let dir = tempfile::tempdir().expect("dir");
        let host = StemsHost::new(false, library_in(dir.path()), None, false);
        match host.model_state() {
            ModelState::NotInstalled(reason) => assert!(reason.contains("manifest"), "{reason}"),
            other => panic!("unexpected state {other:?}"),
        }
        assert!(host.licence().is_none());
    }

    #[test]
    fn a_new_model_is_cached_under_a_new_separator_id() {
        let dir = tempfile::tempdir().expect("dir");
        let models = dir.path().join("db").join(MODEL_DIR);
        std::fs::create_dir_all(&models).expect("models folder");
        let id_for = |sha256: &str| {
            let manifest = format!(
                r#"{{"id":"htdemucs","url":"file:///m.onnx","sha256":"{sha256}",
                    "licenseName":"MIT","licenseText":"text"}}"#
            );
            std::fs::write(models.join(STEM_MANIFEST_FILE), manifest).expect("manifest");
            StemsHost::new(false, library_in(dir.path()), None, false)
                .separator()
                .0
        };
        let first = id_for(&"ab".repeat(32));
        assert_eq!(first, "htdemucs-abababababab");
        assert_ne!(first, id_for(&"cd".repeat(32)));
    }

    #[test]
    fn the_mock_is_installed_and_needs_no_manifest() {
        let dir = tempfile::tempdir().expect("dir");
        let mut host = StemsHost::new(true, library_in(dir.path()), None, false);
        assert_eq!(
            host.model_state(),
            ModelState::Installed(STEM_SEPARATOR_VERSION)
        );
        assert_eq!(host.licence().expect("licence").0, HTDEMUCS_LICENSE_NAME);
        assert!(host.service_if_ready().expect("service").is_some());
    }

    #[test]
    fn a_declined_or_missing_model_refuses_jobs_without_creating_a_service() {
        let dir = tempfile::tempdir().expect("dir");
        let mut host = StemsHost::new(false, library_in(dir.path()), None, false);
        assert!(host.service_if_ready().expect("ok").is_none());
        let job = StemJob {
            track_id: 1,
            path: PathBuf::from("/music/a.wav"),
            content_hash: String::new(),
        };
        assert!(matches!(
            host.submit(job),
            Err(SettingsError::StemsNotReady(_))
        ));
        assert!(host.service.is_none());
    }

    #[test]
    fn an_in_memory_library_has_no_model_folder_or_cache() {
        let host = StemsHost::new(false, om_ui::library::MEMORY_PATH.into(), None, false);
        assert_eq!(host.cache_bytes(), 0);
        assert!(host.cache_root().is_none());
    }
}
