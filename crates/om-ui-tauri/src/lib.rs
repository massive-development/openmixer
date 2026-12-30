#![forbid(unsafe_code)]

//! The Tauri v2 window of the web front end trial (ADR 0009). It owns the window, the Tauri
//! commands, the snapshot stream thread and the control thread that pumps the track loader; the
//! composition (engine, router, theme, demo library) comes from the `openmixer` binary.
//! [`run`] runs on the main thread; see each module for the thread its code runs on.

mod about;
mod artwork;
mod awake;
mod bench;
mod closing;
mod commands;
mod control_loop;
mod controls;
mod deck_info;
mod decks;
mod devices;
mod drive;
mod fx;
mod header;
mod instruments;
mod library;
mod library_commands;
mod library_settings;
mod live_dto;
mod media_keys;
mod notifications;
mod pacer;
mod plugin_window;
mod quit;
mod settings;
mod smoke;
mod stems_settings;
mod stream;
mod stream_slot;
mod strip_ink;
mod video_output;

pub use artwork::{
    encode_artwork, ArtworkChanged, ArtworkStore, ARTWORK_CHANGED_EVENT, ARTWORK_HEADER_LEN,
    ARTWORK_RESYNC_TRACK_ID, QUEUED_ARTWORK, STORED_ARTWORK,
};
pub use bench::{parse_report, write_report, BenchError, BenchReport, Summary};
pub use commands::RunConfig;
pub use control_loop::CONTROL_THREAD;
pub use controls::{control_dtos, ControlDto};
pub use deck_info::{
    DeckInfo, HotcueMetaDto, PeakLevelDto, SectionHintDto, WaveformProgressDto, WaveformStateDto,
    ZoomLevelDto, ZoomPlanDto, PEAKS_HEADER_LEN,
};
pub use decks::{DeckChanged, DeckLibrary, LibrarySetup, LoadFailed};
pub use devices::{
    Choice, ClapSection, DevicesHost, HidSection, LearnChange, MappingChange, MappingConflict,
    MappingFilter, MappingForm, MappingPage, MappingRow, MidiChange, MidiPage, Notice, PluginParam,
    PluginRow, PluginSlotRow, PluginsChange, PluginsPage, View,
};
pub use drive::{
    drive_state, parse_layout, write_json_atomic, ControlRect, DriveError, DriveLayout, DriveOut,
    DriveState, LayoutMap, Viewport,
};
pub use fx::{FxKnobDto, FxRackDto, FxUnitDto, FX_EVENT};
pub use header::{
    audio_dto, automix_dto, broadcast_dto, install_header, loudness_dto, next_length, record_dto,
    AudioBarDto, AutomixAction, AutomixBarDto, BroadcastBarDto, HeaderHost, HeaderParts,
    HeaderState, LoudnessDto, RecordBarDto, TickSetup, Ticker,
};
pub use instruments::{
    PadDto, QueuedDto, SamplerDto, StemDto, StemsDto, SAMPLER_EVENT, STEMS_EVENT,
};
pub use library::{
    AnalysisDto, ColumnDto, HistoryDto, HistoryEntryDto, LibraryView, NamingDto, RowDto,
    SidebarDto, TrackAnalysisDto, TrackDetailDto, MAX_VIEW_ROWS,
};
pub use live_dto::{reason_id, ChoiceDto, LiveDeckDto, LiveFactsDto, LiveReadyDto};
pub use notifications::notify_already_running;
pub use settings::{
    AppearanceChange, AppearancePage, AppearanceResult, AudioChange, AudioDeviceEntry, AudioPage,
    AutomixChange, AutomixPage, BroadcastChange, BroadcastPage, ConnectorChange, ConnectorPage,
    ConnectorStatus, DiscordChange, DiscordPage, DiscordStatus, DmxChange, DmxLimits, DmxPage,
    DvsChange, DvsIssue, DvsPage, DvsStatus, FormatChoice, KeepChoice, LengthChoice,
    LibraryPrefsChange, LibraryPrefsPage, LightingChange, LightingDiscovery, LightingEffectiveMode,
    LightingFound, LightingLimits, LightingPage, LightingPhase, LightingSearch, LightingSetup,
    LightingStatus, OscChange, OscLimits, OscPage, OutputStatus, QueueSource, RecordChange,
    RecordPage, SettingsHost, StemsPrefsChange, StemsPrefsPage, SyncChange, SyncModeChoice,
    SyncPage, ThemeChoice, VideoChange, VideoDeckPage, VideoDeckStatus, VideoFeed, VideoFrameDto,
    VideoPage, VideoStatus,
};
pub use settings::{LaserChange, LaserPage, LaserPhaseDto, LaserStatusDto};
pub use settings::{LinkChange, LinkPage, LinkStatusDto};
pub use settings::{TimecodeChange, TimecodeDeck, TimecodePage, TimecodePort, TimecodeStatusDto};
pub use smoke::{bench_timeout, SMOKE_TIMEOUT};
pub use stream::{run_stream, spawn_stream, PacketSink, StreamConfig, STREAM_THREAD};
pub use strip_ink::{strip_ink_dto, strip_ink_dto_for, StripInkDto};
pub use video_output::{video_packet, VideoDisplayDto, VideoOutputStatus, OUTPUT_LABEL};

use bench::BenchRun;
use commands::ShellState;
use control_loop::ControlLoop;
use decks::Decks;
use instruments::{InstrumentEvent, Instruments};
use library::LibraryQueue;
use media_keys::{MediaSession, MediaWorker};
use om_core::ParameterRouter;
use om_engine::DjEngine;
use om_ui::binding::MixerBinding;
use om_ui::sample_bank::SampleBank;
use om_ui::sampler_binding::SamplerBinding;
use om_ui::stem_binding::StemBinding;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use stream_slot::StreamSlot;
use tauri::{App, Emitter, Manager};

/// The event the front end hears when a deck's track, waveform or cues change.
pub const DECK_CHANGED_EVENT: &str = "deck-changed";
/// Event the control thread emits when a load the front end asked for did not happen.
pub const LOAD_FAILED_EVENT: &str = "load-failed";
/// A controller moved the library selection.
pub const LIBRARY_BROWSED_EVENT: &str = "library-browsed";

/// The lanes' frame cap when none is given (the plan's default).
pub const DEFAULT_FPS_CAP: u32 = 60;

/// How the window runs.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Exit with code 0 once the front end has received a packet, painted and called `ready`. With
    /// a library, the front end first starts deck A (loaded by then) through `control`.
    pub smoke: bool,
    /// The notice the top bar shows (the mock device); `None` for none.
    pub banner: Option<String>,
    /// Show the frame counter in the top bar (a bench run or `--debug-panel`).
    pub hud: bool,
    /// Frame benchmark length in seconds (`--ui-bench`): the front end records its frames, the
    /// report goes to `bench_out` and the window exits 0.
    pub bench_seconds: Option<u32>,
    /// Where a bench run writes its report.
    pub bench_out: PathBuf,
    /// The waveform lanes' frame cap; 0 is uncapped.
    pub fps_cap: u32,
    /// `--ui-drive-out`: where the front end's layout map and the engine's state go; `None` writes
    /// neither.
    pub drive_out: Option<DriveOut>,
    /// Open the sampler drawer at start (`--demo-scene=sampler`).
    pub sampler_open: bool,
    /// Open the FX strip at start (`--demo-scene=fx`).
    pub fx_open: bool,
    /// Start deck A on its stems tab (`--demo-scene=stems`).
    pub stems_tab: bool,
    /// Settings overlay page to open at start (`--settings[=TAB]`), a page id such as `midi`.
    pub settings_tab: Option<String>,
    /// Open the video output window at start (`--video-output`).
    pub video_output: bool,
    /// The main window's opening size (`--ui-window-size=WxH`); `None` keeps `tauri.conf.json`'s.
    pub window_size: Option<(u32, u32)>,
    /// Registers with the OS media controls (media keys, now-playing). Off for `--smoke`, bench
    /// and drive runs.
    pub media_keys: bool,
    /// Send a desktop notification when a recording stops and when the stem queue empties. The
    /// binary turns it off for `--smoke`, `--ui-bench`, `--ui-drive-out` and demo runs; tests leave
    /// it off.
    pub notifications: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            smoke: false,
            banner: None,
            hud: false,
            bench_seconds: None,
            bench_out: std::env::temp_dir().join("openmixer-ui-bench.json"),
            fps_cap: DEFAULT_FPS_CAP,
            drive_out: None,
            sampler_open: false,
            fx_open: false,
            stems_tab: false,
            settings_tab: None,
            video_output: false,
            window_size: None,
            media_keys: true,
            notifications: false,
        }
    }
}

/// The active theme as the front end takes it: the `--om-*` variables and each deck's lane ink.
#[derive(Debug, Clone, Default)]
pub struct ShellTheme {
    pub css: String,
    /// One per engine deck, in deck order.
    pub strip_inks: Vec<StripInkDto>,
}

/// Why the window could not run, or a smoke run failed.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error(transparent)]
    Tauri(#[from] tauri::Error),
    #[error("could not start the smoke watchdog: {0}")]
    Watchdog(std::io::Error),
    #[error("could not start the control thread: {0}")]
    Control(std::io::Error),
    #[error("the front end never called ready (is web/dist built?)")]
    NotReady,
    #[error("the window exited with code {0}")]
    Exit(i32),
    #[error("bench: {0}")]
    Bench(String),
    #[error("bench: the front end never sent its frame statistics")]
    NoBenchResult,
}

/// Sets the process environment the webview reads. Call it first in `main`, before any thread
/// exists, because changing the environment races with threads that read it.
pub fn prepare_environment() {
    disable_dmabuf_renderer();
}

/// Opens the window over `engine` and `router`, styled by `theme`, and returns when it closes.
/// `library`, when given, is built on the control thread and loads the decks the front end shows.
pub fn run(
    engine: Arc<DjEngine>,
    router: Arc<ParameterRouter>,
    theme: ShellTheme,
    library: Option<LibrarySetup>,
    samples: Option<Arc<SampleBank>>,
    settings: Option<Box<dyn SettingsHost>>,
    options: RunOptions,
) -> Result<(), ShellError> {
    let shared = Shared::new(&engine, &router, samples);
    // A smoke run with a library proves a control round trip on the deck it loads.
    let smoke_play = options.smoke && library.is_some();
    let (media, media_worker) = if options.media_keys {
        let (session, worker) = MediaSession::split();
        (Some(session), Some(worker))
    } else {
        (None, None)
    };
    let (bench, bench_wait) = bench_run(&options);
    let (state, ready_wait) = shared.shell_state(theme, &options, smoke_play, bench.clone());
    let video_feed = settings::VideoFeedSlot(settings.as_ref().map(|s| s.video_feed()));
    settings::install(settings);
    let header = header::take_installed();
    let (host, tick) = match header {
        Some(parts) => (Some(parts.host), parts.tick),
        None => (None, None),
    };
    let closing_host = host.clone();
    let app = build_app(
        Arc::clone(&engine),
        router,
        state,
        host,
        media_worker,
        options.window_size,
    )?;
    app.manage(video_feed);
    if options.video_output {
        if let Err(error) = commands::video_output_open(app.handle().clone()) {
            tracing::warn!(%error, "video output");
        }
    }
    if options.smoke {
        smoke::spawn_watchdog(app.handle().clone(), ready_wait, SMOKE_TIMEOUT)?;
    }
    if let (Some(seconds), Some(wait)) = (options.bench_seconds, bench_wait) {
        smoke::spawn_watchdog(app.handle().clone(), wait, smoke::bench_timeout(seconds))?;
    }
    let drive_state = options.drive_out.as_ref().map(|d| d.state.clone());
    let notifier = if options.notifications {
        notifications::Notifier::system()
    } else {
        notifications::Notifier::disabled()
    };
    let playing = Arc::clone(&engine);
    let control = shared.spawn_control(
        &app,
        engine,
        library,
        tick,
        drive_state,
        DesktopHooks { media, notifier },
    )?;
    // Held until the window closes.
    let output = Arc::clone(&app.state::<Arc<video_output::VideoOutput>>());
    let awake = awake::watch(move || {
        output.is_open() || playing.snapshot().decks.iter().any(|d| d.playing)
    });
    let code = app.run_return(move |app, event| {
        closing::on_run_event(app, &event, || {
            if let Some(host) = &closing_host {
                host.shut_down_laser();
            }
        });
    });
    drop(awake);
    settings::uninstall();
    shared.shut_down(control);
    bench_outcome(bench.as_deref())?;
    smoke::outcome(options.smoke && !shared.ready.load(Ordering::Acquire), code)
}

/// The bench run's shared state and the watchdog's end of its signal, for a `--ui-bench` run.
fn bench_run(options: &RunOptions) -> (Option<Arc<BenchRun>>, Option<Receiver<()>>) {
    let Some(seconds) = options.bench_seconds else {
        return (None, None);
    };
    let (done, wait) = mpsc::channel();
    let run = BenchRun {
        seconds,
        out: options.bench_out.clone(),
        outcome: Mutex::new(None),
        done,
    };
    (Some(Arc::new(run)), Some(wait))
}

/// A bench run fails when its report was refused or never came; its error says why.
fn bench_outcome(bench: Option<&BenchRun>) -> Result<(), ShellError> {
    let Some(bench) = bench else { return Ok(()) };
    match lock(&bench.outcome).take() {
        Some(Ok(())) => Ok(()),
        Some(Err(message)) => Err(ShellError::Bench(message)),
        None => Err(ShellError::NoBenchResult),
    }
}

/// Desktop integrations passed to the control thread.
struct DesktopHooks {
    media: Option<MediaSession>,
    notifier: notifications::Notifier,
}

/// State the window's threads share with `run`, which stops them after the window closes.
struct Shared {
    ready: Arc<AtomicBool>,
    streams: Arc<StreamSlot>,
    decks: Arc<Decks>,
    instruments: Arc<Instruments>,
    library: Arc<LibraryQueue>,
    artwork: Arc<ArtworkStore>,
    stop: Arc<AtomicBool>,
    router: Arc<ParameterRouter>,
}

impl Shared {
    fn new(
        engine: &Arc<DjEngine>,
        router: &Arc<ParameterRouter>,
        samples: Option<Arc<SampleBank>>,
    ) -> Self {
        let sampler = samples.map(|bank| {
            SamplerBinding::new(
                Arc::clone(engine),
                Some(router.clone()),
                router.clone(),
                Some(bank),
            )
        });
        let stems = (0..engine.num_decks())
            .map(|deck| StemBinding::typed(Arc::clone(engine), Arc::clone(router), deck))
            .collect();
        let mixer = MixerBinding::typed(Arc::clone(engine), Arc::clone(router));
        Self {
            instruments: Arc::new(Instruments::new(sampler, stems).with_fx(mixer)),
            ready: Arc::new(AtomicBool::new(false)),
            streams: Arc::new(StreamSlot::default()),
            decks: Arc::new(Decks::new(engine)),
            library: Arc::default(),
            artwork: Arc::default(),
            stop: Arc::new(AtomicBool::new(false)),
            router: Arc::clone(router),
        }
    }

    fn shell_state(
        &self,
        theme: ShellTheme,
        options: &RunOptions,
        smoke_play: bool,
        bench: Option<Arc<BenchRun>>,
    ) -> (ShellState, Receiver<()>) {
        let (ready_signal, ready_wait) = mpsc::channel();
        let state = ShellState {
            theme: Mutex::new(theme),
            config: RunConfig {
                smoke: options.smoke,
                bench_seconds: options.bench_seconds,
                fps_cap: options.fps_cap,
                banner: options.banner.clone(),
                hud: options.hud,
                drive: options.drive_out.is_some(),
                sampler_open: options.sampler_open,
                fx_open: options.fx_open,
                stems_tab: options.stems_tab,
                settings_tab: options.settings_tab.clone(),
            },
            drive_layout: options.drive_out.as_ref().map(|d| d.layout.clone()),
            bench,
            smoke_play,
            ready: Arc::clone(&self.ready),
            ready_signal,
            streams: Arc::clone(&self.streams),
            decks: Arc::clone(&self.decks),
            instruments: Arc::clone(&self.instruments),
            library: Arc::clone(&self.library),
            artwork: Arc::clone(&self.artwork),
        };
        (state, ready_wait)
    }

    fn spawn_control(
        &self,
        app: &App,
        engine: Arc<DjEngine>,
        setup: Option<LibrarySetup>,
        tick: Option<TickSetup>,
        drive_state: Option<PathBuf>,
        desktop: DesktopHooks,
    ) -> Result<JoinHandle<()>, ShellError> {
        let DesktopHooks { media, notifier } = desktop;
        let control = ControlLoop {
            engine,
            router: Arc::clone(&self.router),
            decks: Arc::clone(&self.decks),
            library: Arc::clone(&self.library),
            setup,
            tick,
            stop: Arc::clone(&self.stop),
            drive_state,
            instruments: Arc::clone(&self.instruments),
            media,
            media_lead: None,
            notifier,
            artwork: Arc::clone(&self.artwork),
            artwork_runtime: None,
            cue_meta: crate::decks::CueMetaCache::default(),
            suggestions: crate::decks::SuggestionCache::default(),
            remote: Arc::default(),
        };
        let handle = app.handle().clone();
        let emit = move |change: DeckChanged| {
            if let Err(error) = handle.emit(DECK_CHANGED_EVENT, change) {
                tracing::debug!(%error, "deck-changed not delivered");
            }
        };
        let handle = app.handle().clone();
        let failed = move |failure: LoadFailed| {
            tracing::warn!(deck = failure.deck, file = %failure.file, reason = %failure.reason, "load failed");
            if let Err(error) = handle.emit(LOAD_FAILED_EVENT, failure) {
                tracing::debug!(%error, "load-failed not delivered");
            }
        };
        let handle = app.handle().clone();
        let instrument = move |event: InstrumentEvent| {
            let sent = match event {
                InstrumentEvent::Sampler(state) => handle.emit(SAMPLER_EVENT, state),
                InstrumentEvent::Stems(state) => handle.emit(STEMS_EVENT, state),
                InstrumentEvent::Fx(rack) => handle.emit(FX_EVENT, rack),
                InstrumentEvent::Browsed => handle.emit(LIBRARY_BROWSED_EVENT, ()),
            };
            if let Err(error) = sent {
                tracing::debug!(%error, "instrument state not delivered");
            }
        };
        let handle = app.handle().clone();
        let artwork_changed = move |change: ArtworkChanged| {
            if let Err(error) = handle.emit(ARTWORK_CHANGED_EVENT, change) {
                tracing::debug!(%error, "artwork-changed not delivered");
            }
        };
        control
            .spawn(emit, failed, instrument, artwork_changed)
            .map_err(ShellError::Control)
    }

    fn shut_down(&self, control: JoinHandle<()>) {
        self.streams.close();
        self.stop.store(true, Ordering::Release);
        if control.join().is_err() {
            tracing::error!("the control thread panicked");
        }
    }
}

fn build_app(
    engine: Arc<DjEngine>,
    router: Arc<ParameterRouter>,
    state: ShellState,
    header: Option<Arc<dyn HeaderHost>>,
    media_worker: Option<MediaWorker>,
    window_size: Option<(u32, u32)>,
) -> Result<App, ShellError> {
    let mut context = tauri::generate_context!();
    if let (Some((width, height)), Some(main)) =
        (window_size, context.config_mut().app.windows.first_mut())
    {
        main.width = f64::from(width);
        main.height = f64::from(height);
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            quit::exit_on_signals(app.handle().clone());
            if let Some(worker) = media_worker {
                let hwnd = app
                    .get_webview_window("main")
                    .as_ref()
                    .and_then(media_keys::window_handle_address);
                if let Err(error) = worker.spawn(hwnd) {
                    tracing::warn!(%error, "media keys are off");
                }
            }
            Ok(())
        })
        .manage(engine)
        .manage(Arc::new(video_output::VideoOutput::default()))
        .manage(quit::QuitPrompt::default())
        .on_window_event(on_window_event)
        .manage(router)
        .manage(state)
        .manage(header::HeaderSlot(header))
        .invoke_handler(tauri::generate_handler![
            about::about_info,
            commands::theme_css,
            commands::window_resized,
            commands::save_notice,
            commands::run_config,
            commands::bench_done,
            commands::smoke_play,
            commands::ready,
            commands::waveform_style,
            commands::strip_ink,
            commands::control,
            commands::controls,
            commands::start_stream,
            commands::deck_peaks,
            commands::deck_info,
            commands::artwork,
            commands::load_file,
            commands::ui_layout,
            commands::sampler_state,
            commands::sampler_press,
            commands::sampler_release,
            commands::sampler_select,
            commands::sampler_cycle_mode,
            commands::sampler_set_gain,
            commands::sampler_set_pitch,
            commands::sampler_load,
            commands::sampler_clear,
            commands::sampler_stop_all,
            commands::fx_state,
            commands::stems_state,
            library_commands::cue_suggestion_accept,
            library_commands::cue_suggestion_dismiss,
            commands::stem_volume,
            commands::stem_filter,
            commands::stem_mute,
            commands::stem_solo,
            commands::stem_all_on,
            commands::stem_toggle,
            commands::stem_prepare,
            stems_settings::stems_settings,
            stems_settings::stems_settings_change,
            stems_settings::stems_accept_download,
            stems_settings::stems_cancel_download,
            stems_settings::stems_clear_cache,
            stems_settings::stems_live_retest,
            commands::audio_settings,
            commands::audio_change,
            commands::midi_page,
            commands::midi_change,
            commands::mapping_page,
            commands::mapping_change,
            commands::plugins_page,
            commands::plugins_change,
            commands::open_plugin_window,
            commands::appearance_settings,
            commands::appearance_change,
            library_commands::library_view,
            library_commands::library_search,
            library_commands::library_clear_search,
            library_commands::library_select_sidebar,
            library_commands::library_sort,
            library_commands::library_select_row,
            library_commands::library_key,
            library_commands::library_activate,
            library_commands::library_load,
            library_commands::library_history_load,
            library_commands::library_history_more,
            library_commands::library_history_newer,
            library_commands::library_analyse,
            library_commands::library_stems,
            library_commands::library_name,
            library_commands::library_delete_playlist,
            library_commands::library_remove_from_playlist,
            library_commands::library_locate_track,
            library_commands::library_remove_track,
            library_commands::library_drop_on_playlist,
            library_commands::library_drop_playlist,
            library_commands::library_drop_on_row,
            library_commands::library_copy,
            header::header_state,
            header::automix_enable,
            header::automix_length,
            header::automix_press,
            header::automix_queue,
            header::automix_choose_next,
            header::record_toggle,
            header::broadcast_toggle,
            header::loudness_reset,
            header::laser_disarm,
            commands::automix_settings,
            commands::automix_change,
            commands::record_settings,
            commands::record_change,
            commands::broadcast_settings,
            commands::broadcast_change,
            commands::connector_settings,
            commands::connector_change,
            commands::connector_status,
            commands::discord_settings,
            commands::discord_change,
            commands::discord_status,
            commands::dmx_settings,
            commands::dmx_change,
            commands::dmx_status,
            commands::osc_settings,
            commands::osc_change,
            commands::osc_status,
            commands::link_settings,
            commands::link_change,
            commands::link_status,
            commands::lighting_settings,
            commands::lighting_change,
            commands::lighting_status,
            commands::lighting_setup_audio_sync,
            commands::lighting_discover,
            commands::timecode_settings,
            commands::timecode_change,
            commands::timecode_status,
            commands::laser_settings,
            commands::laser_change,
            commands::laser_status,
            commands::dvs_settings,
            commands::dvs_change,
            commands::dvs_status,
            commands::dvs_export,
            commands::dvs_devices,
            commands::video_settings,
            commands::video_change,
            commands::video_status,
            commands::video_frame,
            commands::video_output_open,
            commands::video_output_close,
            commands::video_output_state,
            commands::video_output_frame,
            library_settings::library_prefs,
            library_settings::library_prefs_change,
            library_settings::library_apply_scan_interval,
            library_settings::library_sources,
            library_settings::library_sources_change,
            commands::sync_settings,
            commands::sync_change,
            header::automix_playlists,
        ])
        .build(context)?;
    Ok(app)
}

/// The output window never outlives the main one, closing it by hand is noted, and its keys
/// work once it is focused.
fn on_window_event<R: tauri::Runtime>(window: &tauri::Window<R>, event: &tauri::WindowEvent) {
    let app = window.app_handle();
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        if window.label() == "main" {
            quit::confirm_close(window, api);
        }
    }
    // Opened without focus, its webview never takes the keyboard by itself.
    if matches!(event, tauri::WindowEvent::Focused(true)) && window.label() == OUTPUT_LABEL {
        if let Some(output) = app.get_webview_window(OUTPUT_LABEL) {
            let webview: &tauri::Webview<R> = output.as_ref();
            if let Err(error) = webview.set_focus() {
                tracing::debug!(%error, "video output keyboard focus");
            }
        }
    }
    if !matches!(event, tauri::WindowEvent::Destroyed) {
        return;
    }
    if window.label() == OUTPUT_LABEL {
        app.state::<Arc<video_output::VideoOutput>>().closed();
    } else if window.label() == "main" {
        if let Some(output) = app.get_webview_window(OUTPUT_LABEL) {
            if let Err(error) = output.destroy() {
                tracing::warn!(%error, "closing the video output");
            }
        }
    }
}

/// Locks `mutex`, taking the value over from a thread that panicked while holding it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// ADR 0009: under WSL software rendering this cut WebKitGTK from 213% to 56% CPU.
#[cfg(target_os = "linux")]
fn disable_dmabuf_renderer() {
    const VAR: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    if std::env::var_os(VAR).is_none() {
        std::env::set_var(VAR, "1");
    }
}

#[cfg(not(target_os = "linux"))]
fn disable_dmabuf_renderer() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poisoned_lock_is_taken_over() {
        let mutex = Arc::new(Mutex::new(1));
        let held = Arc::clone(&mutex);
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("poison it");
        })
        .join();
        assert!(mutex.is_poisoned());
        *lock(&mutex) += 1;
        assert_eq!(*lock(&mutex), 2);
    }
}
