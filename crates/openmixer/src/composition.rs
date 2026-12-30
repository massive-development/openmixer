//! The device-free half of the app: engine, parameter router, theme registry, preferences and the
//! applier that pushes preferences into subsystems. The
//! device owner (the binary, or the UI gate) takes the audio side with [`AppComposition::take_audio`]
//! and drives it, so headless and GUI runs share the same wiring.
//!
//! MIDI is attached on demand with [`AppComposition::attach_midi`], over a device backend (the
//! system one, or a mock). Plugins are owned by the composition ([`AppComposition::plugins`]): their
//! parameter targets route through the router, their stages insert into the engine, their maps
//! apply to the MIDI mapper and their themes reach the theme registry (see `crate::plugins`).
//! The library is attached on demand with [`AppComposition::attach_library`].

use crate::app_targets::{
    AppPreferencesTargets, AppTargetsState, AudioDeviceControl, AudioSink, PluginSink,
};
use crate::automix_service::AutomixShared;
use crate::broadcast_service::BroadcastService;
use crate::connector_service::{ConnectorService, DeckTracks};
use crate::control_timer::ControlTimer;
use crate::discord_service::DiscordBotService;
use crate::dmx_service::DmxService;
use crate::dvs_service::DvsService;
use crate::engine_state::EngineStateReader;
use crate::error::AppError;
use crate::hid_service::{self, HidReport, HidService, SharedHidReport};
use crate::laser_level::engine_level;
use crate::laser_service::LaserService;
use crate::lighting_service::LightingService;
use crate::link_service::LinkService;
use crate::live_setup::{LiveSettings, RateSource};
use crate::midi::{FeedbackThread, MidiService};
use crate::offline_hold::HoldCheck;
use crate::osc_service::OscService;
use crate::plugin_slots::PluginHealth;
use crate::plugin_state::{state_file_for, PluginStateStore};
use crate::record_service::RecordService;
use crate::stems_host::StemsHost;
use crate::timecode_service::TimecodeService;
use crate::video_service::VideoService;
use om_audio::{DjEngine, DjEngineAudio};
use om_controllers::hid::{HidBackend, HidError};
use om_controllers::midi::MidiBackend;
use om_core::param_id::Namespace;
use om_core::sync::LockExt;
use om_core::{AutomixSink, CommandSink, ParamId, ParameterRouter, StateReader};
use om_plugins::{InsertAt, InsertPoint, LoadGuard, PluginError, PluginRegistry};
use om_stems::{ModelManifest, StemSeparator, StemService, WeightManager};
use om_ui::library::{default_options, LibraryServices, Options};
use om_ui::mapping_editor::MappingEditorPage;
use om_ui::preferences::{self, LibraryPrefs, Preferences};
use om_ui::preferences_applier::PreferencesApplier;
use om_ui::sample_bank::{self, SampleBank};
use om_ui::settings::{MidiHost, PluginHost};
use om_ui::theme::{default_user_directory, session_theme_override, Source, ThemeRegistry};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Number of decks the app starts with.
pub const DECKS: usize = 2;

/// Stem model manifest, in the `models` folder beside the library. Written by the model install
/// step (S4); absent means stem separation stays off.
pub const STEM_MANIFEST_FILE: &str = "htdemucs.manifest.json";
/// The separator's id and version: part of every stem cache key.
pub const STEM_SEPARATOR_ID: &str = "htdemucs";
pub const STEM_SEPARATOR_VERSION: i32 = 1;

/// The id stems are cached under. It names the model file's hash, so a new model finds no old
/// stems and offers to prepare them again.
pub fn separator_id(manifest: Option<&ModelManifest>) -> String {
    match manifest.and_then(|m| m.sha256.get(..12)) {
        Some(model) => format!("{STEM_SEPARATOR_ID}-{model}"),
        None => STEM_SEPARATOR_ID.to_owned(),
    }
}
const GIB: u64 = 1024 * 1024 * 1024;

/// Environment variable that selects a theme for the session (wins over the saved preference).
pub const THEME_ENV: &str = "OPENMIXER_THEME";

/// Library options for `db_path` (`None`: `OPENMIXER_LIBRARY_DB` or the user data folder) with
/// the preferences' scan settings; errors go to stderr. Shared with the Tauri window, which opens
/// its demo library on its own control thread.
pub fn library_options(prefs: &LibraryPrefs, db_path: Option<PathBuf>) -> Options {
    let mut options = match db_path {
        Some(path) => Options::for_path(path.to_string_lossy().into_owned()),
        None => default_options(),
    };
    options.scan_on_start = prefs.scan_on_start;
    options.scan_interval_ms = i64::from(prefs.scan_interval_minutes.max(1)) * 60_000;
    options.auto_gain = prefs.auto_gain;
    options.auto_gain = prefs.auto_gain;
    options.on_error = Some(Box::new(|message| {
        eprintln!("openmixer: library: {message}")
    }));
    options
}

/// Where the settings overlay saves preferences. A demo run (any `--demo-*` flag, see
/// `flags::demo_run`) saves into `scratch` instead, so a demo never writes the user's file.
pub fn prefs_save_target(demo: bool, user_file: PathBuf, scratch: &std::path::Path) -> PathBuf {
    if demo {
        scratch.join("preferences.json")
    } else {
        user_file
    }
}

/// The subsystems attached on demand. Each preference section drives the matching service; `None`
/// means nothing is attached and the section is only stored.
#[derive(Default)]
pub struct Services {
    /// The library: browser services, analysis and watch folders. Opened by
    /// [`AppComposition::attach_library`]; `None` until then.
    pub library: Option<LibraryServices>,
    /// The MIDI service, once [`AppComposition::attach_midi`] has run: the preferences, the
    /// settings page and the input list all reach it.
    pub midi: Option<Arc<MidiService>>,
    /// The stem service, once [`AppComposition::attach_stems`] found a separator (an installed
    /// model with the `onnx` feature, or the mock). Offline jobs only start when something submits
    /// them; live stems (on by default) start on their own setup thread in the stems host.
    pub stems: Option<Arc<StemService>>,
    /// The sample bank, once [`AppComposition::attach_samples`] has run. Its decodes are installed
    /// by [`SampleBank::pump`], which the window calls from its control tick.
    pub samples: Option<Arc<SampleBank>>,
}

impl Services {
    /// The MIDI service as the preferences and the settings page drive it.
    pub fn midi_host(&self) -> Option<&dyn MidiHost> {
        self.midi.as_deref().map(|midi| midi as &dyn MidiHost)
    }
}

/// A theme registry with the built-in themes and, when given, the user theme folder. The window
/// keeps its own copy of this, loaded the same way.
pub fn load_themes(user_dir: Option<&std::path::Path>) -> ThemeRegistry {
    let mut themes = ThemeRegistry::new();
    themes.load_builtins();
    if let Some(dir) = user_dir {
        let loaded = themes.load_user_directory(dir);
        for error in &loaded.errors {
            eprintln!("openmixer: theme {error}");
        }
    }
    themes
}

/// Audio sink for plugin reloads, which never touch output routing.
struct NoAudio;

impl AudioSink for NoAudio {
    fn set_master_pair(&self, _pair: i32) {}
    fn set_cue_pair(&self, _pair: i32) {}
}

static NO_AUDIO: NoAudio = NoAudio;

pub struct AppComposition {
    pub engine: Arc<DjEngine>,
    pub router: Arc<ParameterRouter>,
    pub themes: ThemeRegistry,
    pub prefs: Preferences,
    /// False when the preferences file exists but could not be read or is from a newer schema:
    /// saving would replace data this build cannot read, so changes are not written.
    pub prefs_replaceable: bool,
    /// Why the stored preferences were not used, for the start banner.
    pub prefs_problem: Option<String>,
    pub services: Services,
    /// The plugins: loaded from the plugin folder by the preferences, or added in-process. Their
    /// parameter targets are routed through [`AppComposition::router`].
    pub plugins: PluginRegistry,
    /// Where the plugins' saved state lives (`plugin-state.json` beside the preferences).
    plugin_state: PluginStateStore,
    /// Where the plugin load marker goes; taken when the guard is installed, before the first load.
    guard_dir: Option<PathBuf>,
    pub(crate) plugin_health: Arc<PluginHealth>,
    /// Why a slot could not be filled on the last sync, for the Plugins page.
    pub(crate) slot_errors: BTreeMap<Option<usize>, String>,
    /// Automix: the `automix.*` target is registered with the router. The window steps the
    /// controller (an [`AutomixRunner`]) once it has a host.
    pub automix: Arc<AutomixShared>,
    /// The sink automix's steps go through (no input observer), for [`AutomixRunner`].
    pub automix_sink: Arc<dyn CommandSink>,
    /// Mix recording: the `record.*` target is registered with the router.
    pub record: Arc<RecordService>,
    /// Live broadcast: the `broadcast.*` target is registered with the router.
    pub broadcast: Arc<BroadcastService>,
    /// Local connector: the `connector.*` target is registered with the router. Nothing listens
    /// until the window calls `start_if_enabled`, or `connector.enable` arrives.
    pub connector: Arc<ConnectorService>,
    /// The built-in Discord bot: the `discord.*` target. It keeps its token in memory until the
    /// window gives it the OS keychain, and connects nowhere until asked.
    pub discord: Arc<DiscordBotService>,
    /// WLED lighting output: the `lighting.*` target. Nothing is sent until the window starts it or the
    /// settings page turns it on.
    pub lighting: Arc<LightingService>,
    /// MTC and LTC output. Idle until the window attaches the outputs and a setting turns it on.
    pub timecode: Arc<TimecodeService>,
    /// Laser output. Disarmed until the operator arms it on the settings page.
    pub laser: Arc<LaserService>,
    /// DMX over Art-Net or sACN. Nothing is sent until the window starts it or the page does.
    pub dmx: Arc<DmxService>,
    /// OSC state output, likewise.
    pub osc: Arc<OscService>,
    /// Ableton Link beat output, likewise.
    pub link: Arc<LinkService>,
    /// Each deck's track text for the connector; the window's control thread refreshes it.
    pub deck_tracks: Arc<DeckTracks>,
    /// DVS: the `dvs.*` target is registered with the router. The window attaches the input.
    pub dvs: Arc<DvsService>,
    /// Video mixing: the `video.*` target is registered with the router. The window starts it.
    pub video: Arc<VideoService>,
    /// The sample bank the control thread pumps once it is attached.
    sample_slot: Arc<OnceLock<Arc<SampleBank>>>,
    /// Keeps the feedback thread running for as long as the MIDI service is attached.
    midi_feedback: Option<FeedbackThread>,
    /// The HID hot-plug thread, when the user has report maps.
    hid: Option<HidService>,
    hid_report: SharedHidReport,
    /// Where the preferences live; the HID map folder sits beside it.
    prefs_dir: PathBuf,
    /// Drives the engine's control clock (sync, slip, FX tempo) from its own thread.
    _control_timer: Option<ControlTimer>,
    applier: PreferencesApplier,
    targets: AppTargetsState,
    audio: Option<DjEngineAudio>,
    /// The library file path, once [`AppComposition::attach_library`] has opened it.
    library_db: Option<String>,
    /// The stems host, until the window takes it.
    stems_host: Option<StemsHost>,
}

impl AppComposition {
    /// Builds the engine and registers its parameters, loads the preferences file (a corrupt file
    /// falls back to defaults and is kept as `.bad`), and loads the built-in and user themes.
    /// Nothing is applied yet; call [`AppComposition::apply_preferences`] after the device exists.
    pub fn new(prefs_file: &std::path::Path, user_themes: Option<PathBuf>) -> Self {
        let (engine, audio) = DjEngine::new(DECKS);
        let engine = Arc::new(engine);
        let router = Arc::new(ParameterRouter::new());
        engine.register(&router);
        let mut plugins = PluginRegistry::new();
        plugins.bind_router(Some(Arc::clone(&router)));
        let mut plugin_state = PluginStateStore::new(state_file_for(prefs_file));
        load_plugin_states(&mut plugin_state, &mut plugins);

        let (prefs, prefs_replaceable, prefs_problem) = match Preferences::load(prefs_file) {
            Ok(p) => (p, true, None),
            Err(error) => {
                eprintln!("openmixer: {error}; using defaults");
                let replaceable = error.allows_replacing_file();
                let kept = if replaceable {
                    "A copy was kept beside it."
                } else {
                    "Changes will not be saved."
                };
                let said = format!("Settings could not be read, using defaults. {kept} ({error})");
                (Preferences::default(), replaceable, Some(said))
            }
        };

        let themes = load_themes(user_themes.as_deref());
        let sample_slot = Arc::new(OnceLock::new());
        let record = RecordService::new(engine.recorder_handle(), &prefs.record);
        router.register_typed(Namespace::Record, record.clone());
        let broadcast = BroadcastService::new(engine.broadcast_handle(), &prefs.broadcast);
        router.register_typed(Namespace::Broadcast, broadcast.clone());
        // Opens nothing until the window attaches an input and starts its worker.
        let dvs = DvsService::new(Arc::clone(&engine), &router, &prefs.dvs);
        router.register_typed(Namespace::Dvs, dvs.clone());
        // Decodes nothing until the window starts its worker.
        let video = VideoService::new(&engine, &prefs.video);
        router.register_typed(Namespace::Video, video.clone());
        let deck_tracks = Arc::<DeckTracks>::default();
        let frames = Arc::clone(&video);
        let connector = ConnectorService::new(
            engine.connector_audio(),
            Arc::clone(&engine),
            deck_tracks.lookup(),
            Arc::new(move || frames.frame_raw()),
            &prefs.connector,
        );
        router.register_typed(Namespace::Connector, connector.clone());
        let discord = DiscordBotService::in_memory(connector.clone(), &prefs.discord);
        router.register_typed(Namespace::Discord, discord.clone());
        let lighting = LightingService::new(engine.lighting_audio(), &prefs.lighting);
        router.register_typed(Namespace::Lighting, lighting.clone());
        let timecode = TimecodeService::new(
            engine.timecode(),
            deck_tracks.lookup(),
            engine.num_decks(),
            &prefs.timecode,
        );
        let laser = LaserService::new(engine_level(&engine), &prefs.laser);
        router.register_typed(Namespace::Laser, laser.clone());
        let dmx = DmxService::new(Arc::clone(&engine), &prefs.dmx);
        let osc = OscService::new(Arc::clone(&engine), deck_tracks.lookup(), &prefs.osc);
        let link = LinkService::new(Arc::clone(&engine), &prefs.link);
        let automix = AutomixShared::new();
        router.register_typed(Namespace::Automix, automix.control());
        // User input (any control, MIDI, string targets) reaches the controller through the
        // observer; automix's own steps go through `automix_sink`, which does not notify it.
        let observed = Arc::clone(&automix);
        router.set_input_observer(Some(Arc::new(move |id: &ParamId, value: f64| {
            observed.notify_user_input(id, value);
        })));
        let automix_sink: Arc<dyn CommandSink> = Arc::new(AutomixSink::new(Arc::clone(&router)));
        let control_timer = match ControlTimer::start(Arc::clone(&engine), Arc::clone(&sample_slot))
        {
            Ok(timer) => Some(timer),
            Err(error) => {
                eprintln!("openmixer: control clock thread: {error}");
                None
            }
        };

        engine.sync().set_settings(prefs.sync);

        Self {
            _control_timer: control_timer,
            automix,
            automix_sink,
            record,
            broadcast,
            connector,
            discord,
            lighting,
            timecode,
            laser,
            dmx,
            osc,
            link,
            deck_tracks,
            dvs,
            video,
            sample_slot,
            engine,
            router,
            themes,
            prefs,
            prefs_replaceable,
            prefs_problem,
            services: Services::default(),
            plugins,
            plugin_state,
            guard_dir: prefs_file.parent().map(PathBuf::from),
            plugin_health: Arc::default(),
            slot_errors: BTreeMap::new(),
            midi_feedback: None,
            hid: None,
            hid_report: SharedHidReport::default(),
            prefs_dir: prefs_file.parent().map(PathBuf::from).unwrap_or_default(),
            applier: PreferencesApplier::new(),
            targets: AppTargetsState::default(),
            audio: Some(audio),
            library_db: None,
            stems_host: None,
        }
    }

    /// Default composition: the preferences file from `OPENMIXER_PREFS` or the user config dir,
    /// and the user theme folder under the home directory.
    pub fn with_defaults() -> Self {
        let home = dirs::home_dir().map(std::path::PathBuf::into_os_string);
        let themes = default_user_directory(home.as_deref());
        Self::new(&preferences::default_file(), themes)
    }

    /// The audio side of the engine, once. The device owner passes it to its device.
    /// Opens the library at `db_path`, or at the default location (`OPENMIXER_LIBRARY_DB` or the user
    /// data folder) when `None`. The scan interval and scan-on-start come from the preferences and
    /// apply from this start on. A library that cannot open leaves the hook empty and returns why.
    pub fn attach_library(&mut self, db_path: Option<PathBuf>) -> Result<(), AppError> {
        let options = library_options(&self.prefs.library, db_path);
        self.library_db = Some(options.db_path.clone());
        self.services.library = Some(LibraryServices::create(options)?);
        Ok(())
    }

    /// Attaches the stems: the host (model state, licence, download, cache) and, when the model is
    /// ready now, the stem service in `services.stems`. The cap comes from `stems.max_cache_gb`.
    /// With `mock`, the mock separator stands in for an installed model. A model that is not
    /// installed is not an error: the host says so and the service is created later, on the first
    /// job after an install. The host goes to the window with [`AppComposition::take_stems_host`].
    ///
    /// Live stems start here when `stems.live` is on (the default): the benchmark runs on a setup
    /// thread and the live service starts once a tier is chosen; any reason they cannot is logged
    /// and shown by the host.
    pub fn attach_stems(&mut self, mock: bool) -> Result<(), AppError> {
        let db = self
            .library_db
            .clone()
            .ok_or_else(|| AppError::Stems("attach the library first".into()))?;
        let max_cache_bytes = u64::try_from(self.prefs.stems.max_cache_gb).unwrap_or(0) * GIB;
        let mut host = StemsHost::new(
            mock,
            db,
            Some(max_cache_bytes),
            self.prefs.stems.auto_prepare,
        );
        self.services.stems = host.service_if_ready()?;
        host.start_live(
            LiveSettings::from_prefs(&self.prefs.stems),
            Some(live_rate_source(&self.engine)),
        );
        self.stems_host = Some(host);
        Ok(())
    }

    /// [`AppComposition::attach_stems`] for a library the caller opens itself (the Tauri window
    /// opens it on its control thread): the stem cache sits beside `library_db`.
    pub fn attach_stems_for(&mut self, library_db: String, mock: bool) -> Result<(), AppError> {
        self.library_db = Some(library_db);
        self.attach_stems(mock)
    }

    /// The sink that carries `Command::LoadStems` to the engine and every other command to the
    /// router. The window's loader sends stem loads through it.
    pub fn stem_command_sink(&self) -> Arc<dyn om_core::CommandSink> {
        let fallback: Arc<dyn om_core::CommandSink> = self.router.clone();
        self.engine.command_sink(Some(fallback))
    }

    /// Opens the sample bank in `dir` (`None` means `<data dir>/samples`) and applies it: gain, pitch
    /// and mode at once, each file that exists queued for decode. Notes (missing files, bad entries)
    /// go to stderr. The bank is kept in `services.samples`.
    pub fn attach_samples(&mut self, dir: Option<PathBuf>) {
        let dir = dir.unwrap_or_else(sample_bank::default_dir);
        let bank = Arc::new(SampleBank::open(
            dir,
            Arc::clone(&self.engine),
            self.stem_command_sink(),
        ));
        bank.apply();
        for note in bank.take_notes() {
            eprintln!("openmixer: samples: {note}");
        }
        let _ = self.sample_slot.set(Arc::clone(&bank));
        self.services.samples = Some(bank);
    }

    /// The stems host, once [`AppComposition::attach_stems`] has run. Taken by the window.
    pub fn take_stems_host(&mut self) -> Option<StemsHost> {
        self.stems_host.take()
    }

    pub fn take_audio(&mut self) -> Option<DjEngineAudio> {
        self.audio.take()
    }

    /// Attaches MIDI over `backend`: parameter updates go to the router, feedback reads the engine,
    /// and the MIDI preference section now opens inputs and loads the map. The system backend, or a
    /// mock for headless runs. A second call replaces the first service.
    pub fn attach_midi(&mut self, backend: Box<dyn MidiBackend>) {
        let state: Arc<dyn StateReader> =
            Arc::new(EngineStateReader::new(Arc::clone(&self.engine)));
        let service = MidiService::new(backend, state);
        let target: Arc<dyn om_core::ParameterTarget> = self.router.clone();
        service.set_target(target);
        match service.start_feedback() {
            Ok(thread) => self.midi_feedback = Some(thread),
            Err(error) => eprintln!("openmixer: MIDI feedback thread: {error}"),
        }
        self.services.midi = Some(service);
    }

    /// Starts HID input for the report maps in the `hid-maps` folder beside the preferences.
    /// Without a map `backend` is never called, so no HID device is touched.
    pub fn attach_hid(&mut self, backend: impl FnOnce() -> Result<Box<dyn HidBackend>, HidError>) {
        let (maps, errors) = hid_service::load_maps(&self.prefs_dir.join(hid_service::MAP_DIR));
        for error in errors {
            eprintln!("openmixer: HID map {error}");
            let line = format!("HID map {error}");
            self.hid_report.lock_unpoisoned().errors.push(line);
        }
        if maps.is_empty() {
            return;
        }
        let state: Arc<dyn StateReader> =
            Arc::new(EngineStateReader::new(Arc::clone(&self.engine)));
        let target: Arc<dyn om_core::ParameterTarget> = self.router.clone();
        let started = backend().map_err(|e| e.to_string()).and_then(|backend| {
            let report = Arc::clone(&self.hid_report);
            HidService::start(backend, maps, state, target, report).map_err(|e| e.to_string())
        });
        match started {
            Ok(service) => self.hid = Some(service),
            Err(error) => {
                eprintln!("openmixer: HID unavailable: {error}");
                let line = format!("HID is unavailable: {error}");
                self.hid_report.lock_unpoisoned().errors.push(line);
            }
        }
    }

    /// HID as the MIDI page shows it.
    pub fn hid_report(&self) -> HidReport {
        self.hid_report.lock_unpoisoned().clone()
    }

    /// Pushes every changed preference section to its subsystem (first call pushes everything).
    /// `audio` is the output routing (`OutputPairs` of the audio model) and `device` the open
    /// device, which is re-initialised only for a stored state it does not already have.
    /// `started_with` is the state the app opened the device with at start-up, if any, so that
    /// state is not initialised a second time.
    pub fn apply_preferences(
        &mut self,
        audio: &dyn AudioSink,
        device: Option<&mut dyn AudioDeviceControl>,
        started_with: Option<&str>,
    ) -> usize {
        self.install_load_guard();
        let plugins: &mut dyn PluginSink = &mut self.plugins;
        let mut targets = AppPreferencesTargets::new(
            &mut self.targets,
            &mut self.themes,
            audio,
            device,
            self.services.midi_host(),
            Some(plugins),
        );
        if let Some(state) = started_with {
            targets.note_audio_requested(state);
        }
        let pushed = self.applier.apply(&mut targets, &self.prefs);
        // OPENMIXER_THEME wins for the session; the saved preference is kept on disk.
        let env = std::env::var(THEME_ENV).ok();
        if let Some(theme) = session_theme_override(env.as_deref()) {
            if !self.themes.select(theme) {
                eprintln!("openmixer: {THEME_ENV} theme '{theme}' not found");
            }
        }
        self.sync_plugin_slots();
        pushed
    }

    /// Creates the plugin stage `stage_id` and inserts it into the engine at `at`/`slot` (channel
    /// or master). The stage stays until its plugin unloads or [`AppComposition::detach_plugin_stage`].
    pub fn attach_plugin_stage(
        &mut self,
        stage_id: &str,
        at: InsertAt,
        slot: usize,
    ) -> Result<(), PluginError> {
        let point: Arc<dyn InsertPoint> = self.engine.mixer_handle();
        self.plugins.attach_stage(stage_id, &point, at, slot)
    }

    /// Clears a slot a plugin stage was attached to.
    pub fn detach_plugin_stage(&mut self, at: InsertAt, slot: usize) {
        let point: Arc<dyn InsertPoint> = self.engine.mixer_handle();
        self.plugins.detach_stage(&point, at, slot);
    }

    /// Applies a plugin's controller map to the MIDI mapper, replacing the live map. Fails when
    /// MIDI is not attached.
    pub fn apply_plugin_midi_map(&self, map_name: &str) -> Result<(), AppError> {
        let service = self
            .services
            .midi
            .as_ref()
            .ok_or(AppError::MidiNotAttached)?;
        Ok(self.plugins.apply_midi_map(map_name, service.mapper())?)
    }

    /// The mapping editor over the attached service's live map. Edits apply to the running mapper
    /// at once (the same path a map load takes); Save writes the effective map file from the
    /// preferences. `None` until MIDI is attached. Call it again after the map file preference
    /// changes: the editor keeps the path it was made with.
    pub fn mapping_editor(&self) -> Option<MappingEditorPage> {
        let service = self.services.midi.as_ref()?;
        Some(MappingEditorPage::new(
            Arc::clone(service.mapper()),
            Some(self.prefs.effective_map_file()),
        ))
    }

    /// The top bar's words when the controller map in use did not load. The bar keeps them until the
    /// app restarts, so they say when.
    pub fn midi_map_banner(&self) -> Option<String> {
        let midi = self.services.midi.as_ref()?;
        midi.map_error(&self.prefs.effective_map_file())?;
        Some("Controller map did not load at start: see Settings, MIDI.".to_owned())
    }

    /// One line on MIDI for the smoke report: the open inputs, the mappings and the devices listed.
    pub fn midi_status(&self) -> String {
        match &self.services.midi {
            Some(midi) => format!(
                "{} input(s) open, {} mapping(s), {} device(s) listed",
                midi.open_inputs().len(),
                midi.mapper().num_mappings(),
                midi.available_inputs().len()
            ),
            None => "not available".to_owned(),
        }
    }

    /// One line on plugins for the smoke report: the loaded plugins, the built-ins not loaded and
    /// the plugin themes.
    pub fn plugins_status(&self) -> String {
        let loaded = self.plugins.plugin_ids();
        let names = if loaded.is_empty() {
            "none".to_owned()
        } else {
            loaded.join(", ")
        };
        let available = PluginHost::builtins(self).len();
        let themes = self
            .themes
            .themes()
            .iter()
            .filter(|e| e.source == Source::Plugin)
            .count();
        format!(
            "{} loaded ({names}), {available} built-in not loaded, {themes} plugin theme(s)",
            loaded.len()
        )
    }

    /// Keeps the plugins' saved state in `file` from now on and reads it (a demo run points this at
    /// its scratch folder, so it neither reads nor writes the user's state). Call before the plugins
    /// load.
    pub fn use_plugin_state_file(&mut self, file: PathBuf) {
        self.plugin_state = PluginStateStore::new(file);
        load_plugin_states(&mut self.plugin_state, &mut self.plugins);
    }

    /// Saves every plugin's state to the state file (a changed set only). Called when a plugin is
    /// unloaded or the folder reloaded, and when the window closes. Problems go to stderr.
    pub fn persist_plugin_states(&mut self) {
        let states = self.plugins.plugin_states();
        for error in self.plugins.take_state_errors() {
            eprintln!("openmixer: {error}");
        }
        if let Err(error) = self.plugin_state.save(&states) {
            eprintln!(
                "openmixer: could not save {}: {error}",
                self.plugin_state.path().display()
            );
        }
    }

    /// Reloads the plugin folder applied last (the Plugins page's Reload button). Themes are
    /// re-forwarded, and the selection is restored when its plugin theme is back.
    pub fn reload_plugins(&mut self) {
        let mut targets = AppPreferencesTargets::new(
            &mut self.targets,
            &mut self.themes,
            &NO_AUDIO,
            None,
            self.services.midi_host(),
            Some(&mut self.plugins),
        );
        targets.reload_plugins();
        self.sync_plugin_slots();
        self.persist_plugin_states();
    }

    /// Keeps the plugin load marker in `dir` (a demo run points it at its scratch folder). Call
    /// before the first preferences apply.
    pub fn use_load_guard_dir(&mut self, dir: PathBuf) {
        self.guard_dir = Some(dir);
    }

    /// Only a run that is about to load installs the guard, so merely composing writes nothing.
    fn install_load_guard(&mut self) {
        let Some(dir) = self.guard_dir.take() else {
            return;
        };
        let (guard, issues) = LoadGuard::open(&dir);
        for issue in &issues {
            eprintln!("openmixer: {issue}");
        }
        self.plugins.set_load_guard(Some(guard));
    }

    /// `--no-plugins`: nothing is loaded this run. Stored slots and states are left as they are.
    pub fn disable_plugins(&mut self) {
        self.plugins.set_disabled(true);
    }
}

/// The fastest playback rate among the decks in live stem mode (1.0 when none is), for the live
/// runtime check.
pub fn live_rate_source(engine: &Arc<DjEngine>) -> RateSource {
    let engine = Arc::clone(engine);
    Arc::new(move || {
        (0..engine.num_decks())
            .filter_map(|deck| engine.deck_snapshot(deck))
            .filter(|s| s.stems_live != om_core::LiveStemState::Off)
            .map(|s| s.effective_rate.abs())
            .fold(1.0, f64::max)
    })
}

/// Reads the state file into the store and hands the states to the registry, so a plugin gets its
/// state when it loads. Problems with the file go to stderr.
fn load_plugin_states(store: &mut PluginStateStore, plugins: &mut PluginRegistry) {
    let loaded = store.load();
    for issue in &loaded.issues {
        eprintln!("openmixer: {issue}");
    }
    plugins.set_saved_states(loaded.states);
}

/// The htdemucs separator over ONNX Runtime, when the model is installed and the `onnx` feature is
/// built in. `None` (with a line on stderr) otherwise.
#[cfg(feature = "onnx")]
pub(crate) fn installed_separator(
    weights: &WeightManager,
    manifest: &ModelManifest,
    hold: HoldCheck,
) -> Result<Option<Arc<dyn StemSeparator>>, AppError> {
    use om_stems::{
        default_threads, effective_device, effective_ort_options, Device, HtDemucsSeparator,
        OrtInference, OrtOptions,
    };
    if !weights.is_installed(manifest) {
        eprintln!(
            "openmixer: stem model {} is not installed; stems are off",
            manifest.id
        );
        return Ok(None);
    }
    let contract = manifest.contract_or_default();
    // `OPENMIXER_STEMS_ORT` overrides session options (debugging, memory measurement).
    let options = effective_ort_options(OrtOptions {
        threads: Some(default_threads()),
        ..OrtOptions::default()
    });
    let inference = OrtInference::load_with(
        &weights.model_file(manifest),
        contract.clone(),
        &options,
        // Offline jobs run on CPU or `auto`; the device preference is for live stems.
        // `OPENMIXER_STEMS_DEVICE` overrides it.
        effective_device(Device::Auto),
    )
    .map_err(|e| AppError::Stems(e.to_string()))?;
    let separator = HtDemucsSeparator::new(
        separator_id(Some(manifest)),
        STEM_SEPARATOR_VERSION,
        inference,
        contract,
    )
    .map_err(|e| AppError::Stems(e.to_string()))?
    .pausing_while(hold);
    Ok(Some(Arc::new(separator)))
}

#[cfg(not(feature = "onnx"))]
pub(crate) fn installed_separator(
    _weights: &WeightManager,
    _manifest: &ModelManifest,
    _hold: HoldCheck,
) -> Result<Option<Arc<dyn StemSeparator>>, AppError> {
    eprintln!("openmixer: built without the onnx feature; stem separation is off");
    Ok(None)
}
