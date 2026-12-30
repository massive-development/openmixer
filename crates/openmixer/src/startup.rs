//! Start-up steps the window uses (Tauri, in the binary's `gui_tauri.rs`): the
//! output (cpal, or the mock for `--mock-device`), starting an output on the engine once the preferences reached it, and the
//! demo library's tracks and decks (always in the scratch folder).

use crate::audio_settings::{
    CpalBackend, MockBackend, OutputBackend, OutputSettings, SharedOutput,
};
use crate::composition::AppComposition;
use crate::flags::{self, DemoScene};
use crate::plugin_state::state_file_for;
use crate::{demo_map, demo_scene, library_smoke, AppError};
use om_audio::DjEngineAudio;
use om_engine::DjEngine;
use om_ui::labels::{notice_text, Notice};
use om_ui::library::{LibraryServices, TrackLoader};
use std::path::{Path, PathBuf};

/// The silent mock output, started by the window like the cpal one. It stores no choice.
pub fn mock_output() -> SharedOutput {
    let backend: Box<dyn OutputBackend> = Box::new(MockBackend::default());
    let output = SharedOutput::new(OutputSettings::new(backend).without_memory());
    if let Err(error) = output.lock().start_up("") {
        // The default mock cannot fail to open; keep the window up with no device if it does.
        eprintln!("openmixer: mock device: {error}");
    }
    output
}

/// The output a window runs on, and the notice it shows (if any).
pub struct OpenedOutput {
    pub output: SharedOutput,
    pub banner: Option<String>,
    /// The stored device state the output was opened with, so `start_output` does not reopen it.
    pub started_with: Option<String>,
}

/// The cpal output at the `stored` setup (else the default output), or the silent mock when `mock`
/// is set. The mock shows the demo notice unless `demo_run` (staged for screenshots).
pub fn open_output(mock: bool, demo_run: bool, stored: &str) -> OpenedOutput {
    if mock {
        let banner = (!demo_run).then(|| notice_text(Notice::Demo).to_owned());
        return OpenedOutput {
            output: mock_output(),
            banner,
            started_with: None,
        };
    }
    open_on(Box::new(CpalBackend), stored)
}

/// The output on `backend`. When no device opens it stays there with none, so one can be chosen.
pub fn open_on(backend: Box<dyn OutputBackend>, stored: &str) -> OpenedOutput {
    let output = SharedOutput::new(OutputSettings::new(backend));
    let banner = output.lock().start_up(stored).err().map(|e| no_sound(&e));
    OpenedOutput {
        output,
        banner,
        // Tried either way: the preferences must not try it again.
        started_with: (!stored.is_empty()).then(|| stored.to_owned()),
    }
}

fn no_sound(error: &AppError) -> String {
    format!("No sound: {error}. Pick a device in Settings, Audio.")
}

/// Pushes the preferences into `output`'s routing and device, then starts it on `audio`.
/// `started_with` is the stored state the device was opened with, so it is not opened twice.
pub fn start_output(
    composition: &mut AppComposition,
    output: &SharedOutput,
    audio: DjEngineAudio,
    started_with: Option<&str>,
) -> Result<(), AppError> {
    {
        let mut settings = output.lock();
        let pairs = settings.pairs();
        composition.apply_preferences(&pairs, Some(&mut *settings), started_with);
    }
    output.lock().start(Box::new(audio))
}

/// Starts `opened` on `audio` and returns it with its banner. With no device, or one that does not
/// start, the window stays up without sound and says why; a check (`must_sound`) fails instead.
pub fn start_or_stay_silent(
    composition: &mut AppComposition,
    opened: OpenedOutput,
    audio: DjEngineAudio,
    must_sound: bool,
) -> Result<(SharedOutput, Option<String>), AppError> {
    let started_with = opened.started_with.as_deref();
    match start_output(composition, &opened.output, audio, started_with) {
        Ok(()) => Ok((opened.output, opened.banner)),
        Err(error) if must_sound => Err(error),
        Err(error) => {
            eprintln!("openmixer: could not start the audio device: {error}");
            // Why it did not open says more than "no device" from the start.
            let banner = opened.banner.unwrap_or_else(|| no_sound(&error));
            Ok((opened.output, Some(banner)))
        }
    }
}

/// Points a demo run's writable paths at `scratch`: the plugin state beside its scratch preferences
/// file, its recording folder and its controller map. With `with_map`, writes the merged fixture
/// controller map into the scratch map folder first; otherwise the map path is an absent scratch
/// file. None of them ever points at the user's folders.
pub fn scope_demo_writes(composition: &mut AppComposition, scratch: &Path, with_map: bool) {
    let prefs_file = scratch.join("preferences.json");
    composition.use_plugin_state_file(state_file_for(&prefs_file));
    composition.use_load_guard_dir(scratch.to_path_buf());

    let mut record = composition.prefs.record.clone();
    record.folder = scratch.join("recordings").to_string_lossy().into_owned();
    composition.record.set_prefs(&record);
    composition.prefs.record = record;

    let map_dir = scratch.join("map");
    let map_path = if with_map {
        match demo_map::write_demo_map(&map_dir) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("openmixer: demo map: {error}");
                map_dir.join(demo_map::DEMO_MAP_FILE)
            }
        }
    } else {
        map_dir.join("midi-user-map.json")
    };
    composition.prefs.midi.map_file = map_path.to_string_lossy().into_owned();
}

/// `--demo-lighting`: points lighting at a stand-in strip on loopback and turns it on, in memory
/// and the scratch preferences only.
pub fn stage_demo_lighting(composition: &mut AppComposition) {
    match composition.lighting.stage_demo(&composition.prefs.lighting) {
        Ok(staged) => {
            composition.lighting.set_prefs(&staged);
            composition.lighting.set_enabled(true);
            composition.prefs.lighting = staged;
        }
        Err(error) => {
            // The stored device must not be driven by a demo.
            composition.prefs.lighting.enabled = false;
            composition.lighting.set_prefs(&composition.prefs.lighting);
            eprintln!("openmixer: demo lighting: {error}");
        }
    }
}

/// The file `--demo-scene=track` links in (from [`flags::DEMO_TRACK_ENV`]); `Err` says why that
/// scene cannot run without it.
pub fn demo_user_track(scene: Option<DemoScene>) -> Result<Option<PathBuf>, String> {
    let track = flags::demo_track(std::env::var_os(flags::DEMO_TRACK_ENV));
    if scene == Some(DemoScene::Track) && track.is_none() {
        return Err(format!(
            "--demo-scene=track needs {} set to an audio file",
            flags::DEMO_TRACK_ENV
        ));
    }
    Ok(track)
}

/// Ingests the demo tracks into the scratch library at `root`: for `--demo-scene=track` the
/// user's file (linked, sorting first) with the generated tracks, else the generated tracks.
pub fn ingest_demo_tracks(
    services: &mut LibraryServices,
    root: &Path,
    scene: Option<DemoScene>,
    user_track: Option<&Path>,
) -> Result<usize, AppError> {
    let (Some(DemoScene::Track), Some(source)) = (scene, user_track) else {
        return library_smoke::ingest_generated(services, root);
    };
    library_smoke::link_user_track(root, source)?;
    let count = library_smoke::ingest_generated_plus(services, root, 1)?;
    library_smoke::queue_all_for_analysis(services)?;
    Ok(count)
}

/// Loads the second demo track into deck B and parks it; parks deck A too unless `scene` places
/// it. A failed load only says so on stderr.
pub fn load_demo_deck_b(
    services: &mut LibraryServices,
    loader: &mut TrackLoader,
    engine: &DjEngine,
    scene: Option<DemoScene>,
) {
    match library_smoke::load_nth_into_deck(services, loader, engine, 1, 1) {
        Ok(_) => demo_scene::park(engine, 1),
        Err(error) => eprintln!("openmixer: demo deck B: {error}"),
    }
    // The sampler and stems scenes stage only the window, so deck A is parked for them too.
    if matches!(scene, None | Some(DemoScene::Sampler | DemoScene::Stems)) {
        demo_scene::park(engine, 0);
    }
}
