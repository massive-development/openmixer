//! `--features gui-tauri` (the default build, ADR 0009): the Tauri window over the app composition. It
//! opens the stored output device (else the default one); `--mock-device`, `--smoke`, the checks and
//! every demo flag run on the silent mock instead, and a device that does not open falls back to the
//! mock with a notice. Every `--demo-*` flag is a demo run on a scratch library, preferences, map,
//! recordings and plugin state: `--demo-library` loads two generated tracks into decks A and B
//! (`--demo-scene=NAME` also stages the scene), `--demo-map` loads the fixture controller map on the
//! mock MIDI backend, `--demo-automix` loads click tracks with automix on and deck A playing, and
//! `--demo-record` starts a recording into the scratch folder. `--settings[=TAB]` opens the settings
//! overlay on the named tab (Audio when bare). Without a demo flag a plain run opens the user's
//! library with empty decks (the front end loads files into them), and the smoke, bench and drive
//! runs open none. `--smoke` exits 0 once the front end has received a snapshot packet, painted and
//! called `ready`; with a demo library the front end first starts deck A through `control`, and the
//! run fails unless the engine then reports deck A playing. `--ui-bench=SECONDS` (1..=600) records
//! the front end's frames for that long after a 3 s warm-up, writes the report to
//! `OPENMIXER_BENCH_OUT` (or `ui-bench.json` in the scratch folder) and exits 0; `--ui-fps-cap=N`
//! (0..=1000, 0 uncapped, default 60) caps the waveform lanes' frame rate. `--ui-drive-out=<path>`
//! (for `tools/ui-drive.py`) has the front end write its controls' rectangles to `<path>` and the
//! control thread rewrite the engine's state to `<path>.state` at 10 Hz; nothing is written without it.

use crate::gui_tauri_header::TauriHeader;
use crate::gui_tauri_settings::{PrefsStore, TauriSettings};
use om_core::ParameterRouter;
use om_engine::DjEngine;
use om_ui::library::StemSource;
use om_ui::library::{LibraryServices, TrackLoader};
use om_ui::main_layout::resolve_density;
use om_ui::preferences::LibraryPrefs;
use om_ui::sample_bank::SampleBank;
use om_ui::stems::{StemHost, StemJob, StemLabel, StemQueue};
use om_ui_tauri::{
    install_header, DeckLibrary, DriveOut, HeaderParts, LibrarySetup, RunOptions, SettingsHost,
    ShellError, ShellTheme, TickSetup, DEFAULT_FPS_CAP,
};
use openmixer::audio_settings::{OutputWatch, SharedOutput};
use openmixer::automix_settings::apply_automix_prefs;
use openmixer::composition::{library_options, prefs_save_target, AppComposition};
use openmixer::connector_service::{file_token_saver, ConnectorService};
use openmixer::discord_service::DiscordBotService;
use openmixer::dmx_service::DmxService;
use openmixer::dvs_service;
use openmixer::flags::DemoScene;
use openmixer::lighting_service::LightingService;
use openmixer::link_service::LinkService;
use openmixer::midi_sim::MidiSim;
use openmixer::osc_service::OscService;
use openmixer::secret_store::KeyringStore;
use openmixer::startup::{
    demo_user_track, ingest_demo_tracks, load_demo_deck_b, open_output, scope_demo_writes,
    stage_demo_lighting, start_or_stay_silent,
};
use openmixer::stems_host::StemsHost;
use openmixer::timecode_service::{MidiFactory, TimecodeService};
use openmixer::{demo_scene, library_smoke, wiring, AppError};
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;

/// The size the window opens at (`tauri.conf.json`), until the front end reports the real one.
pub(crate) const WINDOW_SIZE: (i32, i32) = (1600, 960);

/// The environment variable naming the bench report's file.
const BENCH_OUT_ENV: &str = "OPENMIXER_BENCH_OUT";

/// `--ui-bench=SECONDS` and `--ui-fps-cap=N` as the run takes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Frames {
    bench_seconds: Option<u32>,
    fps_cap: u32,
}

/// The flag naming the drive run's layout map; its state file sits beside it.
const DRIVE_FLAG: &str = "--ui-drive-out";
const WINDOW_SIZE_FLAG: &str = "--ui-window-size=";

/// How the window runs: the smoke check, the frame flags, the bench report's file, the drive
/// files, and whether the frame counter shows.
struct Window<'a> {
    smoke: bool,
    frames: Frames,
    out: &'a Path,
    drive: Option<DriveOut>,
    hud: bool,
    /// Open the user's library (a plain run); the checks and the demos never touch it.
    user_library: bool,
    /// Separate with the mock instead of an installed model (`--mock-stems`).
    mock_stems: bool,
    /// Settings overlay page to open at start (`--settings[=TAB]`).
    settings_tab: Option<String>,
    /// `--ui-window-size`: the main window's opening size.
    window_size: Option<(u32, u32)>,
    /// Open the video output window at start (`--video-output`).
    video_output: bool,
    /// `--no-plugins`: nothing is loaded this run.
    no_plugins: bool,
}

/// The output choice: the silent mock or the sound card, and whether a demo is staged (no notice).
struct Device {
    mock: bool,
    demo_run: bool,
}

/// What a demo run stages: the library and scene, plus the `--demo-*` extras. Every demo flag runs
/// on the silent mock device and a scratch library, preferences, map, recordings and plugin state.
struct Demo {
    scene: Option<DemoScene>,
    user_track: Option<PathBuf>,
    map: bool,
    automix: bool,
    record: bool,
    /// `--demo-lighting`: the stand-in strip.
    lighting: bool,
}

pub fn main(args: &[String]) -> ExitCode {
    // Before any thread exists: the environment is not safe to change once threads read it.
    om_ui_tauri::prepare_environment();
    let smoke = args.iter().any(|a| a == "--smoke");
    let parsed = settings_of(args)
        .and_then(|settings_tab| Ok((settings_tab, demo_of(args)?)))
        .and_then(|(settings_tab, demo)| Ok((settings_tab, demo, frames_of(args, smoke)?)))
        .and_then(|(settings_tab, demo, frames)| Ok((settings_tab, demo, frames, drive_of(args)?)))
        .and_then(|parsed| Ok((parsed, window_size_of(args)?)));
    let ((settings_tab, demo, frames, drive), window_size) = match parsed {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("openmixer: {message}");
            return ExitCode::FAILURE;
        }
    };
    let sim = match MidiSim::from_args(args) {
        Ok(sim) => sim,
        Err(message) => {
            eprintln!("openmixer: {message}");
            return ExitCode::FAILURE;
        }
    };
    let out = bench_out(
        std::env::var_os(BENCH_OUT_ENV),
        &library_smoke::scratch_dir(),
    );
    // Demos and checks keep their library, samples and stems in a scratch folder, never the user's.
    let user_library = !mock_of_checks(args, smoke, demo.is_some());
    let scratch = (demo.is_some() || !user_library).then(library_smoke::scratch_dir);
    let window = Window {
        smoke,
        frames,
        out: &out,
        drive,
        hud: hud_of(args, frames),
        user_library,
        mock_stems: openmixer::flags::mock_stems(args)
            || demo.as_ref().and_then(|d| d.scene) == Some(DemoScene::Stems),
        settings_tab,
        video_output: openmixer::flags::video_output(args),
        no_plugins: openmixer::flags::no_plugins(args),
        window_size,
    };
    let device = device_of(args, smoke, demo.is_some());
    let result = run_window(window, device, demo, sim, scratch.as_deref());
    // The library closed with the control thread; the scratch folder goes with the run, unless
    // it holds the bench report.
    let keep =
        frames.bench_seconds.is_some() && scratch.as_deref().is_some_and(|r| out.starts_with(r));
    if let Some(root) = scratch.filter(|_| !keep) {
        let _ = std::fs::remove_dir_all(root);
    }
    result
}

/// The output and MIDI choice: the silent mock for checks and demos, and the demo banner rules.
fn device_of(args: &[String], smoke: bool, demo: bool) -> Device {
    Device {
        mock: mock_of(args, smoke, demo),
        demo_run: demo,
    }
}

/// The silent mock for `--mock-device`, and for the runs that must never reach a sound card: the
/// smoke check, a bench, a drive run and any demo.
fn mock_of(args: &[String], smoke: bool, demo: bool) -> bool {
    mock_of_checks(args, smoke, demo) || args.iter().any(|a| a == "--mock-device")
}

/// The smoke check, a bench, a drive run or a demo: runs that stay off the sound card and keep out
/// of the user's library.
fn mock_of_checks(args: &[String], smoke: bool, demo: bool) -> bool {
    let bench_or_drive = args
        .iter()
        .any(|a| a.starts_with("--ui-bench") || a.starts_with(DRIVE_FLAG));
    smoke || demo || bench_or_drive
}

/// The frame counter shows for whoever tunes the window: a bench run, or `--debug-panel` (the flag
/// that shows GPUI's device and latency panel).
fn hud_of(args: &[String], frames: Frames) -> bool {
    frames.bench_seconds.is_some() || args.iter().any(|a| a == "--debug-panel")
}

/// Media controls attach only to a plain interactive run, never to smoke, bench or drive runs.
fn media_keys_enabled(smoke: bool, bench_seconds: Option<u32>, drive: bool) -> bool {
    !smoke && bench_seconds.is_none() && !drive
}

/// System notifications attach only to a plain interactive run, never to smoke, bench, drive or
/// demo runs.
fn notifications_enabled(smoke: bool, bench_seconds: Option<u32>, drive: bool, demo: bool) -> bool {
    !smoke && bench_seconds.is_none() && !drive && !demo
}

/// The bench and frame-cap flags; a bench cannot share a run with `--smoke`.
fn frames_of(args: &[String], smoke: bool) -> Result<Frames, String> {
    let bench_seconds = int_flag(args, "--ui-bench=", 1, 600)?;
    if smoke && bench_seconds.is_some() {
        return Err("--ui-bench and --smoke cannot run together".to_owned());
    }
    let fps_cap = int_flag(args, "--ui-fps-cap=", 0, 1000)?.unwrap_or(DEFAULT_FPS_CAP);
    Ok(Frames {
        bench_seconds,
        fps_cap,
    })
}

/// The integer after `prefix`, in `min..=max`; `Ok(None)` when the flag is absent.
fn int_flag(args: &[String], prefix: &str, min: u32, max: u32) -> Result<Option<u32>, String> {
    let Some(text) = args.iter().find_map(|a| a.strip_prefix(prefix)) else {
        return Ok(None);
    };
    let flag = prefix.trim_end_matches('=');
    match text.parse::<u32>() {
        Ok(n) if (min..=max).contains(&n) => Ok(Some(n)),
        _ => Err(format!(
            "{flag} needs a whole number from {min} to {max}, not {text:?}"
        )),
    }
}

/// `--ui-window-size=<width>x<height>`: the main window's opening size, for layout checks.
fn window_size_of(args: &[String]) -> Result<Option<(u32, u32)>, String> {
    let Some(text) = args.iter().find_map(|a| a.strip_prefix(WINDOW_SIZE_FLAG)) else {
        return Ok(None);
    };
    let side = |n: &str| n.parse::<u32>().ok().filter(|n| (1..=16_384).contains(n));
    match text.split_once('x').map(|(w, h)| (side(w), side(h))) {
        Some((Some(w), Some(h))) => Ok(Some((w, h))),
        _ => Err(format!(
            "--ui-window-size needs <width>x<height>, not {text:?}"
        )),
    }
}

/// `--ui-drive-out=<path>`: the caller names the file (nothing is written without the flag); it
/// must be a file in a folder that exists, so a typo fails at start rather than silently.
fn drive_of(args: &[String]) -> Result<Option<DriveOut>, String> {
    let Some(arg) = args.iter().find(|a| a.starts_with(DRIVE_FLAG)) else {
        return Ok(None);
    };
    let text = arg
        .strip_prefix(DRIVE_FLAG)
        .and_then(|rest| rest.strip_prefix('='))
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("{DRIVE_FLAG} needs a file path: {DRIVE_FLAG}=<path>"))?;
    drive_path(Path::new(text)).map(|path| Some(DriveOut::new(path)))
}

fn drive_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_dir() || text_ends_with_separator(path) {
        return Err(format!(
            "{DRIVE_FLAG} names a folder, not a file: {}",
            path.display()
        ));
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if parent.is_some_and(|p| !p.is_dir()) {
        return Err(format!("{DRIVE_FLAG}: no folder for {}", path.display()));
    }
    Ok(path.to_path_buf())
}

fn text_ends_with_separator(path: &Path) -> bool {
    path.as_os_str()
        .to_string_lossy()
        .ends_with(std::path::MAIN_SEPARATOR)
}

/// `--settings[=TAB]`: the settings overlay page to open at start; `Err` names an unknown tab.
fn settings_of(args: &[String]) -> Result<Option<String>, String> {
    openmixer::flags::settings_tab(args).map(|tab| tab.map(str::to_owned))
}

/// The bench report's file: `OPENMIXER_BENCH_OUT` when set and not empty, else in `scratch`
/// (never the user's folders).
fn bench_out(env: Option<OsString>, scratch: &Path) -> PathBuf {
    env.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| scratch.join("ui-bench.json"))
}

/// `Some` for any `--demo-*` flag (`flags::demo_run`); `Err` names a bad scene or a missing file.
fn demo_of(args: &[String]) -> Result<Option<Demo>, String> {
    if !openmixer::flags::demo_run(args) {
        return Ok(None);
    }
    let scene = openmixer::flags::demo_scene(args)?;
    let user_track = demo_user_track(scene)?;
    Ok(Some(Demo {
        scene,
        user_track,
        map: openmixer::flags::demo_map(args),
        automix: openmixer::flags::demo_automix(args),
        record: openmixer::flags::demo_record(args),
        lighting: openmixer::flags::demo_lighting(args),
    }))
}

/// The FX scene: channel A's echo runs at half mix.
fn stage_fx(engine: &DjEngine) {
    let fx = engine.fx();
    let Some(rack) = fx.channel_rack(0) else {
        return;
    };
    if let Some(echo) = rack.find_unit("echo").and_then(|i| rack.unit(i)) {
        echo.set_mix(0.5);
        echo.set_enabled(true);
    }
}

fn run_window(
    window: Window,
    device: Device,
    demo: Option<Demo>,
    sim: Option<MidiSim>,
    scratch: Option<&Path>,
) -> ExitCode {
    let prefs_file = prefs_save_target(
        device.demo_run,
        om_ui::preferences::default_file(),
        &library_smoke::scratch_dir(),
    );
    // One copy per settings folder: a second one would overwrite the first's preferences.
    let _instance_lock = match crate::gui_tauri_settings::lock_instance(&prefs_file) {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => {
            eprintln!("openmixer: another copy is already running");
            om_ui_tauri::notify_already_running();
            return ExitCode::FAILURE;
        }
        Err(message) => {
            eprintln!("openmixer: {message}");
            None
        }
    };
    let mut composition = AppComposition::with_defaults();
    if window.no_plugins {
        composition.disable_plugins();
    }
    // Before the audio start and MIDI apply, so every demo path is scratch and the demo map loads
    // through the normal preferences apply, never from or into the user's folder.
    if let (Some(root), Some(demo)) = (scratch, demo.as_ref()) {
        scope_demo_writes(&mut composition, root, demo.map);
        if demo.lighting {
            stage_demo_lighting(&mut composition);
        }
        if demo.automix {
            composition.automix.control().set_enabled(true);
        }
    }
    // Before the audio start, so the first preferences push opens the stored inputs.
    attach_midi(&mut composition, &device, sim.as_ref());
    attach_hid(&mut composition, &device);
    let Some((output, banner)) = start_audio(&mut composition, &device, window.smoke) else {
        return ExitCode::FAILURE;
    };
    // The audio start's preferences push loaded the map; an audio warning goes first.
    let banner = banner
        .or_else(|| composition.prefs_problem.clone())
        .or_else(|| composition.midi_map_banner())
        .or_else(|| composition.plugin_banner());
    // Reopens an output that goes away.
    let watch = OutputWatch::start(output.clone())
        .map_err(|error| eprintln!("openmixer: audio devices are not watched: {error}"))
        .ok();
    // After the audio start, so the input can match the output rate. Mock and demo runs stay off
    // the sound card.
    composition.dvs.attach_input(if device.mock {
        dvs_service::no_input("audio input is off on the mock device")
    } else {
        dvs_service::system_input()
    });
    composition.dvs.start();
    composition.video.start();
    let record_service = Arc::clone(&composition.record);
    if demo.as_ref().is_some_and(|d| d.record) {
        composition.record.start();
    }
    let engine = Arc::clone(&composition.engine);
    let demo_run = demo.is_some();
    let round_trip = window.smoke && demo_run;
    let scene = demo.as_ref().and_then(|d| d.scene);
    let library_db = library_db_path(&composition, scratch);
    let stems = attach_stems(&mut composition, &library_db, window.mock_stems);
    let samples = attach_samples(&mut composition, scratch, demo_run);
    let prefs = &composition.prefs.library;
    let library = match demo.zip(scratch) {
        Some((demo, root)) => Some(demo_library(root, prefs, Arc::clone(&engine), demo, stems)),
        None if window.user_library => Some(user_library(prefs, Arc::clone(&engine), stems)),
        None => None,
    };
    // Checks and demos never open a port on their own.
    let unattended =
        demo_run || window.smoke || window.frames.bench_seconds.is_some() || window.drive.is_some();
    let media_keys = media_keys_enabled(
        window.smoke,
        window.frames.bench_seconds,
        window.drive.is_some(),
    );
    let notifications = notifications_enabled(
        window.smoke,
        window.frames.bench_seconds,
        window.drive.is_some(),
        demo_run,
    );
    let options = RunOptions {
        smoke: window.smoke,
        banner,
        hud: window.hud,
        bench_seconds: window.frames.bench_seconds,
        bench_out: window.out.to_path_buf(),
        fps_cap: window.frames.fps_cap,
        drive_out: window.drive,
        sampler_open: scene == Some(DemoScene::Sampler),
        fx_open: scene == Some(DemoScene::Fx),
        stems_tab: scene == Some(DemoScene::Stems),
        settings_tab: window.settings_tab.clone(),
        window_size: window.window_size,
        video_output: window.video_output,
        media_keys,
        notifications,
    };
    let router = Arc::clone(&composition.router);
    if scene == Some(DemoScene::Fx) {
        stage_fx(&engine);
    }
    install_header(HeaderParts {
        host: Arc::new(header_host(&composition, &router, &output)),
        tick: Some(control_tick(&composition)),
    });
    let opening = window.window_size.map_or(WINDOW_SIZE, |(w, h)| {
        let side = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
        (side(w), side(h))
    });
    let theme = shell_theme(&composition, engine.num_decks(), opening);
    let connector = start_connector(&composition, &prefs_file, unattended);
    let discord = start_discord(&composition, unattended);
    let lighting = start_lighting(&composition, unattended);
    // A simulated controller keeps the whole run off MIDI hardware, timecode output included.
    let mock_midi = device.mock || sim.is_some();
    let timecode = start_timecode(&composition, &output, mock_midi, unattended);
    let laser = Arc::clone(&composition.laser);
    if device.mock {
        // Demo and check runs never reach a projector.
        laser.set_connector(Arc::new(|_, _| {
            Err(om_laser::LaserError::Refused(
                "laser output is off on mock runs",
            ))
        }));
    }
    let (dmx, osc) = start_outputs(&composition, unattended);
    let link = start_link(&composition, &output, unattended);
    let composition = Rc::new(RefCell::new(composition));
    let store = Rc::new(PrefsStore::new(
        Rc::clone(&composition),
        output.clone(),
        prefs_file,
    ));
    let settings = TauriSettings::new(store, output.clone(), device.mock, engine.num_decks());
    let settings: Box<dyn SettingsHost> = Box::new(settings.opening_at(opening));
    // After the preferences push, so the map is loaded and the input is open.
    let replay = sim.and_then(|sim| {
        sim.start()
            .map_err(|error| eprintln!("openmixer: MIDI simulation: {error}"))
            .ok()
    });
    let result = om_ui_tauri::run(
        Arc::clone(&engine),
        router,
        theme,
        library,
        samples,
        Some(settings),
        options,
    );
    // Lights first: the services after them may wait seconds. The window already disarmed the
    // laser; this covers a run that ended without its close event.
    laser.shutdown();
    dmx.shutdown();
    // The window is gone: what the plugins hold now is what the next start restores.
    composition.borrow_mut().persist_plugin_states();
    drop(composition);
    let played = round_trip.then(|| deck_a_playing(&engine));
    drop(replay);
    // While the output still runs, so the strip is released before the audio stops.
    lighting.shutdown();
    timecode.shutdown();
    osc.shutdown();
    link.shutdown();
    // Finishes the files of a recording still running, so a quit never leaves one broken.
    record_service.stop();
    // The bot first: it reads from the connector.
    discord.shutdown();
    connector.shutdown();
    // No retry may reopen the output once it is shut down.
    drop(watch);
    output.lock().shutdown();
    if result.is_ok() && window.frames.bench_seconds.is_some() {
        println!("openmixer tauri bench written to {}", window.out.display());
    }
    report(result, window.smoke, played)
}

/// Where the library file is: the scratch folder's for a demo or a check, else the user's.
fn library_db_path(composition: &AppComposition, scratch: Option<&Path>) -> String {
    match scratch {
        Some(root) => root.join("library.db").to_string_lossy().into_owned(),
        None => library_options(&composition.prefs.library, None).db_path,
    }
}

/// What the window hands the control thread for stems: the host that separates, and the loader's
/// settings (the cache, whether a track's stems load with it, the sink that loads them).
struct StemsSetup {
    host: StemsHost,
    auto_load: bool,
    sink: Arc<dyn om_core::CommandSink>,
}

/// Attaches the stems host beside the library file; a problem only turns the stems off.
fn attach_stems(
    composition: &mut AppComposition,
    library_db: &str,
    mock: bool,
) -> Option<StemsSetup> {
    if let Err(error) = composition.attach_stems_for(library_db.to_owned(), mock) {
        eprintln!("openmixer: stems unavailable: {error}");
        return None;
    }
    Some(StemsSetup {
        host: composition.take_stems_host()?,
        auto_load: composition.prefs.stems.auto_load,
        sink: composition.stem_command_sink(),
    })
}

/// Starts the sample bank once the device runs (decodes use its rate). A demo writes its eight
/// generated samples first; a check keeps its bank in the scratch folder, never the user's.
fn attach_samples(
    composition: &mut AppComposition,
    scratch: Option<&Path>,
    demo: bool,
) -> Option<Arc<SampleBank>> {
    let dir = scratch.map(|root| root.join("samples"));
    if let (true, Some(dir)) = (demo, &dir) {
        if let Err(error) = openmixer::sampler_demo::write_demo_bank(dir) {
            eprintln!("openmixer: demo samples: {error}");
        }
    }
    composition.attach_samples(dir);
    composition.services.samples.clone()
}

/// Hands `stems` to the loader and the library setup's host.
fn configure_stems(
    loader: &mut TrackLoader,
    stems: Option<StemsSetup>,
) -> Option<Box<dyn StemHost>> {
    let StemsSetup {
        host,
        auto_load,
        sink,
    } = stems?;
    let source = host.cache_root().map(|root| {
        let (sep_id, version) = StemHost::separator(&host);
        StemSource {
            root,
            sep_id,
            version,
        }
    });
    loader.configure_stems(source, auto_load, Some(sink));
    loader.configure_live(Some(host.live_provider()));
    Some(Box::new(host))
}

/// The header's host over the composition's automix and recorder. The stored Automix settings are
/// pushed into the service first, as every start does.
fn header_host(
    composition: &AppComposition,
    router: &Arc<ParameterRouter>,
    output: &SharedOutput,
) -> TauriHeader {
    apply_automix_prefs(&composition.automix, &composition.prefs.automix);
    TauriHeader::new(
        Arc::clone(&composition.engine),
        Arc::clone(router),
        Arc::clone(&composition.automix),
        Arc::clone(&composition.record),
        Arc::clone(&composition.broadcast),
        Arc::clone(&composition.laser),
        output.clone(),
    )
    .watching(composition.plugin_health())
}

/// The automix runner, built on the control thread once the library hub exists (its host reads the
/// library and the track loader, which cannot leave that thread) and stepped at 30 Hz there. It
/// steps only while automix is on or mixing, and it sends its moves through the sink that does not
/// count as the DJ's own input.
fn automix_tick(composition: &AppComposition) -> TickSetup {
    let automix = Arc::clone(&composition.automix);
    let sink = Arc::clone(&composition.automix_sink);
    let engine = Arc::clone(&composition.engine);
    let prefs = composition.prefs.automix.clone();
    Box::new(move |hub| {
        let mut runner =
            wiring::automix_runner_over(automix, sink, &engine, Some(hub), &prefs, automix_seed());
        Box::new(move |engine: &DjEngine, now| runner.step(engine, now))
    })
}

/// Starts the local connector when its setting is on; a token it generates goes to `prefs_file`.
fn start_connector(
    composition: &AppComposition,
    prefs_file: &Path,
    unattended: bool,
) -> Arc<ConnectorService> {
    let connector = Arc::clone(&composition.connector);
    if composition.prefs_replaceable {
        connector.set_token_saver(file_token_saver(prefs_file.to_owned()));
    }
    if !unattended {
        connector.start_if_enabled();
    }
    connector
}

/// Gives the Discord bot the OS keychain and starts it when its setting is on. Checks and demos
/// keep the in-memory store, so they never touch the user's keychain.
fn start_discord(composition: &AppComposition, unattended: bool) -> Arc<DiscordBotService> {
    let discord = Arc::clone(&composition.discord);
    if !unattended {
        discord.set_store(Arc::new(KeyringStore::default()));
        discord.start_if_enabled();
    }
    discord
}

/// Starts WLED lighting when its setting is on. Checks and demos send nothing.
fn start_lighting(composition: &AppComposition, unattended: bool) -> Arc<LightingService> {
    let lighting = Arc::clone(&composition.lighting);
    if !unattended {
        lighting.start_if_enabled();
    }
    lighting
}

/// Gives timecode the output routing and MIDI, and starts it when a setting is on. Mock runs get a
/// mock MIDI backend; checks and demos send nothing.
fn start_timecode(
    composition: &AppComposition,
    output: &SharedOutput,
    mock: bool,
    unattended: bool,
) -> Arc<TimecodeService> {
    let timecode = Arc::clone(&composition.timecode);
    let midi: MidiFactory = if mock {
        let backend = om_controllers::midi::MockBackend::new();
        backend.add_output("Mock timecode desk");
        Arc::new(
            move || Ok(Box::new(backend.clone()) as Box<dyn om_controllers::midi::MidiBackend>),
        )
    } else {
        Arc::new(om_controllers::midi::system_backend)
    };
    timecode.attach(output.lock().pairs(), midi);
    if !unattended {
        timecode.apply();
    }
    timecode
}

/// Gives Link the output's latency and joins the session when its setting is on. Checks and demos
/// join nothing.
fn start_link(
    composition: &AppComposition,
    output: &SharedOutput,
    unattended: bool,
) -> Arc<LinkService> {
    let link = Arc::clone(&composition.link);
    link.attach(output.clone());
    if !unattended {
        link.start_if_enabled();
    }
    link
}

/// Starts the DMX and OSC outputs when their settings are on. Checks and demos send nothing.
fn start_outputs(
    composition: &AppComposition,
    unattended: bool,
) -> (Arc<DmxService>, Arc<OscService>) {
    let (dmx, osc) = (Arc::clone(&composition.dmx), Arc::clone(&composition.osc));
    if !unattended {
        dmx.start_if_enabled();
        osc.start_if_enabled();
    }
    (dmx, osc)
}

/// The control thread's step: automix, then the track text the connector and broadcast send.
fn control_tick(composition: &AppComposition) -> TickSetup {
    let automix = automix_tick(composition);
    let tracks = Arc::clone(&composition.deck_tracks);
    let broadcast = Arc::clone(&composition.broadcast);
    let lookup = tracks.lookup();
    Box::new(move |hub| {
        let mut automix = automix(hub);
        let hub = hub.clone();
        Box::new(move |engine: &DjEngine, now| {
            automix(engine, now);
            tracks.refresh(&hub.borrow().loader, engine.num_decks());
            broadcast.follow(&engine.snapshot(), &lookup);
        })
    })
}

/// A seed for the queue's shuffle: the clock, so two runs pick differently.
fn automix_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
}

/// The control round trip's verdict: the front end's `deck0.play` reached the engine.
fn deck_a_playing(engine: &DjEngine) -> bool {
    engine.snapshot().decks.first().is_some_and(|d| d.playing)
}

/// MIDI: the system backend on a real run; a mock controller on the runs that stay off hardware
/// (`--mock-device`, checks and demos), so none of them opens a device. `--midi-sim` replaces
/// either with the recorded device.
fn attach_midi(composition: &mut AppComposition, device: &Device, sim: Option<&MidiSim>) {
    if let Some(sim) = sim {
        composition.attach_midi(sim.backend());
        if let Some(midi) = composition.services.midi.as_deref() {
            sim.connect(midi);
        }
        eprintln!(
            "openmixer: MIDI is simulated: device {:?}, trace {:?} ({} messages)",
            sim.device(),
            sim.trace().name,
            sim.trace().events.len()
        );
    } else if device.mock {
        let midi = om_controllers::midi::MockBackend::new();
        midi.add_input("Mock controller");
        composition.attach_midi(Box::new(midi));
    } else {
        match om_controllers::midi::system_backend() {
            Ok(backend) => composition.attach_midi(backend),
            Err(error) => eprintln!("openmixer: MIDI unavailable: {error}"),
        }
    }
}

/// HID: the system backend, only on a real run and only when the user has report maps.
fn attach_hid(composition: &mut AppComposition, device: &Device) {
    if !device.mock {
        composition.attach_hid(|| {
            let backend = om_controllers::hid::SystemBackend::open()?;
            Ok(Box::new(backend) as Box<dyn om_controllers::hid::HidBackend>)
        });
    }
}

/// The engine on the chosen output with the preferences applied, and the notice the top bar shows;
/// `None` once it said why it could not start.
fn start_audio(
    composition: &mut AppComposition,
    device: &Device,
    smoke: bool,
) -> Option<(SharedOutput, Option<String>)> {
    let Some(audio) = composition.take_audio() else {
        eprintln!("openmixer: the audio side was already taken");
        return None;
    };
    let stored = composition.prefs.audio.device_state.clone();
    let opened = open_output(device.mock, device.demo_run, &stored);
    start_or_stay_silent(composition, opened, audio, smoke)
        .map_err(|error| eprintln!("openmixer: could not start the audio device: {error}"))
        .ok()
}

/// Opens the scratch library and loads the demo decks, on the window's control thread (the
/// library services cannot move between threads). Never the user's library.
fn demo_library(
    root: &Path,
    prefs: &LibraryPrefs,
    engine: Arc<DjEngine>,
    demo: Demo,
    stems: Option<StemsSetup>,
) -> LibrarySetup {
    let root = root.to_path_buf();
    let options_prefs = prefs.clone();
    Box::new(move || {
        let options = library_options(&options_prefs, Some(root.join("library.db")));
        let mut services = LibraryServices::create(options)
            .map_err(|error| eprintln!("openmixer: library unavailable: {error}"))
            .ok()?;
        let mut loader = TrackLoader::new(&mut services, engine.num_decks());
        let mut stems = configure_stems(&mut loader, stems);
        if demo.automix {
            if let Err(error) = load_automix_demo(&mut services, &mut loader, &engine, &root) {
                eprintln!("openmixer: demo automix: {error}");
            }
        } else if let Err(error) =
            load_demo_decks(&mut services, &mut loader, &engine, &root, &demo)
        {
            eprintln!("openmixer: demo decks: {error}");
        }
        if demo.scene == Some(DemoScene::Stems) {
            if let Err(error) = demo_stems(
                &services,
                &mut loader,
                &engine,
                stems.as_mut().map(|host| &mut **host as &mut dyn StemHost),
            ) {
                eprintln!("openmixer: demo stems: {error}");
            }
        }
        Some(DeckLibrary {
            services,
            loader,
            stems,
        })
    })
}

/// Opens the user's library (as the GPUI window does) on the control thread, with empty decks: the
/// front end loads files into them.
fn user_library(
    prefs: &LibraryPrefs,
    engine: Arc<DjEngine>,
    stems: Option<StemsSetup>,
) -> LibrarySetup {
    let prefs = prefs.clone();
    Box::new(move || {
        let mut services = LibraryServices::create_or_temporary(library_options(&prefs, None))
            .map_err(|error| eprintln!("openmixer: library unavailable: {error}"))
            .ok()?;
        let mut loader = TrackLoader::new(&mut services, engine.num_decks());
        let stems = configure_stems(&mut loader, stems);
        Some(DeckLibrary {
            services,
            loader,
            stems,
        })
    })
}

/// As the GPUI demo: ingest, deck A, deck B (parked), then the scene on deck A.
fn load_demo_decks(
    services: &mut LibraryServices,
    loader: &mut TrackLoader,
    engine: &DjEngine,
    root: &Path,
    demo: &Demo,
) -> Result<(), AppError> {
    ingest_demo_tracks(services, root, demo.scene, demo.user_track.as_deref())?;
    library_smoke::load_first_into_deck0(services, loader, engine)?;
    load_demo_deck_b(services, loader, engine, demo.scene);
    if let Some(scene) = demo.scene {
        demo_scene::apply(scene, engine);
    }
    Ok(())
}

/// The automix demo: click tracks queued for analysis, deck A loaded, every track analysed before
/// deck A plays so the queue has a candidate from the first tick (as the removed GPUI demo did).
fn load_automix_demo(
    services: &mut LibraryServices,
    loader: &mut TrackLoader,
    engine: &DjEngine,
    root: &Path,
) -> Result<(), AppError> {
    library_smoke::ingest_demo_automix(services, root)?;
    library_smoke::queue_all_for_analysis(services)?;
    library_smoke::load_first_into_deck0(services, loader, engine)?;
    library_smoke::wait_for_analysis(services)?;
    engine.deck(0).play();
    Ok(())
}

/// `--demo-scene=stems` (with the mock separator): separates deck A's track, waits for the job for
/// a bounded time, then loads its stems so the stem controls are live.
fn demo_stems(
    services: &LibraryServices,
    loader: &mut TrackLoader,
    engine: &DjEngine,
    host: Option<&mut dyn StemHost>,
) -> Result<(), String> {
    let track = loader
        .loaded_track(0)
        .cloned()
        .ok_or("deck A has no track")?;
    let host = host.ok_or("no stems host")?;
    let job = StemJob {
        track_id: track.id,
        path: PathBuf::from(&track.path),
        content_hash: track.content_hash.clone(),
    };
    let (sep_id, version) = host.separator();
    let mut queue = StemQueue::default();
    queue
        .prepare(host, services.library(), std::slice::from_ref(&job))
        .map_err(|error| error.to_string())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        match queue.label(services.library(), track.id, (&sep_id, version)) {
            StemLabel::Ready => break,
            StemLabel::Failed => return Err("separation failed".into()),
            _ if std::time::Instant::now() > deadline => return Err("separation timed out".into()),
            _ => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    loader
        .toggle_stems(engine, services, 0)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The active theme (the saved one, or `OPENMIXER_THEME`) as CSS at the density a `size` window
/// takes, and the waveform lane ink of each of the engine's `decks`.
pub(crate) fn shell_theme(
    composition: &AppComposition,
    decks: usize,
    size: (i32, i32),
) -> ShellTheme {
    let tokens = composition.themes.current();
    let density = resolve_density(composition.prefs.density, tokens, size);
    ShellTheme {
        css: om_ui_bridge::theme_css(tokens, density),
        strip_inks: (0..decks)
            .map(|deck| om_ui_tauri::strip_ink_dto_for(tokens, density, deck))
            .collect(),
    }
}

/// `played` is the round trip's verdict, when the smoke run made one.
fn report(result: Result<(), ShellError>, smoke: bool, played: Option<bool>) -> ExitCode {
    match result {
        Ok(()) if played == Some(false) => {
            eprintln!("openmixer: tauri smoke: deck A is not playing after the front end's play");
            ExitCode::FAILURE
        }
        Ok(()) if smoke => {
            if played == Some(true) {
                println!("openmixer tauri control round trip ok");
            }
            println!("openmixer tauri smoke ok");
            ExitCode::SUCCESS
        }
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("openmixer: tauri window: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn settings_of_names_the_overlay_page_or_refuses_an_unknown_one() {
        assert_eq!(settings_of(&args(&["--mock-device"])), Ok(None));
        assert_eq!(
            settings_of(&args(&["--settings"])),
            Ok(Some("audio".to_owned()))
        );
        assert_eq!(
            settings_of(&args(&["--settings=MIDI"])),
            Ok(Some("midi".to_owned()))
        );
        assert_eq!(
            settings_of(&args(&["--settings=recording"])),
            Ok(Some("recording".to_owned()))
        );
        assert_eq!(
            settings_of(&args(&["--settings=video"])),
            Ok(Some("video".to_owned()))
        );
        assert!(settings_of(&args(&["--settings=nosuchtab"])).is_err());
    }

    #[test]
    fn demo_flags_select_their_staged_state() {
        let demo = |list: &[&str]| demo_of(&args(list)).unwrap().expect("a demo run");
        let map = demo(&["--demo-map"]);
        assert!(map.map && !map.automix && !map.record && map.scene.is_none());
        let library = demo(&["--demo-library"]);
        assert!(!library.map && !library.automix && !library.record);
        let automix = demo(&["--demo-automix"]);
        assert!(automix.automix && !automix.map && !automix.record);
        let record = demo(&["--demo-record"]);
        assert!(record.record && !record.map && !record.automix);
        let scene = demo(&["--demo-scene=sampler"]);
        assert_eq!(scene.scene, Some(DemoScene::Sampler));
        let combined = demo(&["--demo-library", "--demo-map", "--demo-record"]);
        assert!(combined.map && combined.record && !combined.automix);
        // Not a demo flag or an incomplete scene flag stays on the user's paths.
        assert!(demo_of(&args(&["--mock-device"])).unwrap().is_none());
        assert!(demo_of(&args(&["--demo-scene"])).unwrap().is_none());
    }

    #[test]
    fn every_demo_flag_runs_on_the_mock_with_scratch_preferences() {
        let scratch = Path::new("/tmp/om-demo-scratch");
        let user_prefs = PathBuf::from("/home/user/.config/OpenMixer/preferences.json");
        for flag in openmixer::flags::DEMO_FLAGS {
            let a = args(&[flag]);
            let demo = demo_of(&a).unwrap();
            assert!(demo.is_some(), "{flag} is a demo");
            let device = device_of(&a, false, demo.is_some());
            assert!(device.mock, "{flag} must not open a sound card");
            assert!(device.demo_run, "{flag} is a demo run");
            assert!(mock_of_checks(&a, false, true), "{flag} uses scratch data");
            assert_eq!(
                prefs_save_target(device.demo_run, user_prefs.clone(), scratch),
                scratch.join("preferences.json"),
                "{flag}"
            );
        }
        let scene = args(&["--demo-scene=cues"]);
        let demo = demo_of(&scene).unwrap();
        assert!(demo.is_some());
        assert!(device_of(&scene, false, demo.is_some()).mock);
        // `--demo-map` alone still forces the mock, without `--mock-device`.
        let map = args(&["--demo-map"]);
        assert!(!map.iter().any(|a| a == "--mock-device"));
        assert!(device_of(&map, false, demo_of(&map).unwrap().is_some()).mock);
    }

    #[test]
    fn the_smoke_bench_drive_and_demo_runs_never_reach_a_sound_card() {
        let mock = |list: &[&str], smoke: bool, demo: bool| mock_of(&args(list), smoke, demo);
        assert!(!mock(&[], false, false));
        assert!(!mock(&["--debug-panel", "--ui-fps-cap=30"], false, false));
        assert!(mock(&["--mock-device"], false, false));
        assert!(mock(&["--smoke"], true, false));
        assert!(mock(&["--demo-library"], false, true));
        assert!(mock(&["--ui-bench=5"], false, false));
        assert!(mock(&["--ui-drive-out=/tmp/d.json"], false, false));
    }

    #[test]
    fn only_a_plain_run_opens_the_users_library() {
        let checks =
            |list: &[&str], smoke: bool, demo: bool| mock_of_checks(&args(list), smoke, demo);
        assert!(!checks(&[], false, false));
        assert!(
            !checks(&["--mock-device"], false, false),
            "a mock-device run is still the user's"
        );
        assert!(checks(&["--smoke"], true, false));
        assert!(checks(&["--demo-library"], false, true));
        assert!(checks(&["--ui-bench=5"], false, false));
        assert!(checks(&["--ui-drive-out=/tmp/d.json"], false, false));
    }

    #[test]
    fn the_frame_counter_shows_for_a_bench_or_the_debug_panel_flag() {
        let hud = |list: &[&str]| {
            let a = args(list);
            frames_of(&a, false).map(|f| hud_of(&a, f))
        };
        assert_eq!(hud(&["--mock-device"]), Ok(false));
        assert_eq!(hud(&["--mock-device", "--ui-fps-cap=30"]), Ok(false));
        assert_eq!(hud(&["--mock-device", "--debug-panel"]), Ok(true));
        assert_eq!(hud(&["--mock-device", "--ui-bench=5"]), Ok(true));
        assert_eq!(hud(&["--debug-panel", "--demo-scene=cues"]), Ok(true));
    }

    #[test]
    fn frame_flags_default_to_no_bench_and_a_60_fps_cap() {
        let frames = frames_of(&args(&["--mock-device"]), false).unwrap();
        assert_eq!(
            frames,
            Frames {
                bench_seconds: None,
                fps_cap: 60
            }
        );
    }

    #[test]
    fn media_keys_are_off_for_smoke_bench_and_drive_runs() {
        assert!(media_keys_enabled(false, None, false));
        assert!(!media_keys_enabled(true, None, false));
        assert!(!media_keys_enabled(false, Some(5), false));
        assert!(!media_keys_enabled(false, None, true));
    }

    #[test]
    fn notifications_are_off_for_checks_and_demo_runs() {
        assert!(notifications_enabled(false, None, false, false));
        assert!(!notifications_enabled(true, None, false, false));
        assert!(!notifications_enabled(false, Some(5), false, false));
        assert!(!notifications_enabled(false, None, true, false));
        assert!(!notifications_enabled(false, None, false, true));
    }

    #[test]
    fn bench_seconds_parse_within_their_range() {
        let parse = |a: &str| frames_of(&args(&[a]), false).map(|f| f.bench_seconds);
        assert_eq!(parse("--ui-bench=1"), Ok(Some(1)));
        assert_eq!(parse("--ui-bench=600"), Ok(Some(600)));
        for bad in [
            "--ui-bench=0",
            "--ui-bench=601",
            "--ui-bench=",
            "--ui-bench=2.5",
            "--ui-bench=-3",
            "--ui-bench=ten",
        ] {
            let error = parse(bad).unwrap_err();
            assert!(
                error.contains("--ui-bench needs a whole number from 1 to 600"),
                "{bad}: {error}"
            );
        }
    }

    #[test]
    fn fps_cap_parses_zero_as_uncapped_and_refuses_out_of_range() {
        let parse = |a: &str| frames_of(&args(&[a]), false).map(|f| f.fps_cap);
        assert_eq!(parse("--ui-fps-cap=0"), Ok(0));
        assert_eq!(parse("--ui-fps-cap=1000"), Ok(1000));
        assert_eq!(parse("--ui-fps-cap=144"), Ok(144));
        assert!(parse("--ui-fps-cap=1001").is_err());
        assert!(parse("--ui-fps-cap=fast").is_err());
    }

    #[test]
    fn a_bench_refuses_the_smoke_run() {
        assert!(frames_of(&args(&["--ui-bench=5"]), true).is_err());
        assert!(frames_of(&args(&["--ui-fps-cap=30"]), true).is_ok());
    }

    #[test]
    fn no_drive_flag_writes_nothing() {
        assert_eq!(
            drive_of(&args(&["--mock-device", "--demo-library"])),
            Ok(None)
        );
    }

    #[test]
    fn the_drive_flag_names_the_layout_file_and_its_state_beside_it() {
        let dir = std::env::temp_dir();
        let file = dir.join("om-drive-test.json");
        let flag = format!("--ui-drive-out={}", file.display());
        let out = drive_of(&args(&["--mock-device", &flag])).unwrap().unwrap();
        assert_eq!(out.layout, file);
        assert_eq!(out.state, dir.join("om-drive-test.json.state"));
        let relative = drive_of(&args(&["--ui-drive-out=drive.json"]))
            .unwrap()
            .unwrap();
        assert_eq!(relative.layout, PathBuf::from("drive.json"));
    }

    #[test]
    fn the_drive_flag_refuses_no_path_a_folder_or_a_missing_folder() {
        let dir = std::env::temp_dir();
        let folder = format!("--ui-drive-out={}", dir.display());
        let trailing = format!("--ui-drive-out={}/", dir.join("x").display());
        let missing = format!(
            "--ui-drive-out={}",
            dir.join("om-no-such-dir-q").join("d.json").display()
        );
        for bad in [
            "--ui-drive-out",
            "--ui-drive-out=",
            "--ui-drive-outx",
            &folder,
            &trailing,
            &missing,
        ] {
            let error = drive_of(&args(&[bad])).unwrap_err();
            assert!(error.contains("--ui-drive-out"), "{bad}: {error}");
        }
    }

    #[test]
    fn bench_out_takes_the_environment_or_the_scratch_folder() {
        let scratch = Path::new("/tmp/openmixer-smoke-1");
        let env = Some(OsString::from("/x/bench.json"));
        assert_eq!(bench_out(env, scratch), PathBuf::from("/x/bench.json"));
        assert_eq!(
            bench_out(Some(OsString::new()), scratch),
            scratch.join("ui-bench.json")
        );
        assert_eq!(bench_out(None, scratch), scratch.join("ui-bench.json"));
    }
}
