//! The live stems part of `--headless --smoke --mock-stems`: live stems on the mock network
//! (`ControlledInference` with a short fixed delay) go through the app's own path. The benchmark
//! runs, a generated track loads into deck 0 through the track loader (no cached stems, so live
//! stems attach), and the deck's snapshot must report separated audio. Everything lives in a
//! scratch folder; nothing plays and nothing is downloaded.

use crate::composition::{AppComposition, DECKS};
use crate::error::AppError;
use crate::library_smoke::{scratch_dir, write_wav};
use crate::live_setup::LiveSettings;
use om_core::LiveStemState;
use om_stems::{Device, TierPreference};
use om_ui::library::TrackLoader;
use om_ui::stems::LiveStemsState;
use std::time::{Duration, Instant};

/// Longest the benchmark and the first separated segment may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Runs the check and returns the live stems status line. `render` runs a few audio blocks on the
/// mock device: the audio thread drains the ring after the deck's hand-over.
pub fn run(composition: &mut AppComposition, render: &mut dyn FnMut()) -> Result<String, AppError> {
    let root = scratch_dir().join("live-stems");
    std::fs::create_dir_all(root.join("music"))?;
    let result = check(composition, &root, render);
    let _ = std::fs::remove_dir_all(&root);
    result
}

fn check(
    composition: &mut AppComposition,
    root: &std::path::Path,
    render: &mut dyn FnMut(),
) -> Result<String, AppError> {
    composition.attach_library(Some(root.join("library.db")))?;
    composition.attach_stems(true)?;
    let mut host = composition
        .take_stems_host()
        .ok_or(AppError::Smoke("the stems host did not attach"))?;
    // On whatever the user's preferences say: this checks the live path itself.
    host.start_live(
        LiveSettings {
            on: true,
            device: Device::Auto,
            tier: TierPreference::Automatic,
        },
        None,
    );
    let provider = host.live_provider();
    let ready = wait(|| !matches!(provider.state(), LiveStemsState::Starting));
    let state = provider.state();
    if !ready || !state.is_ready() {
        return Err(AppError::Stems(format!("live stems: {}", state.line())));
    }
    let track = root.join("music").join("live.wav");
    write_wav(&track, 220.0)?;
    let engine = std::sync::Arc::clone(&composition.engine);
    let services = composition
        .services
        .library
        .as_mut()
        .ok_or(AppError::Smoke("the library did not attach"))?;
    let mut loader = TrackLoader::new(services, DECKS);
    loader.configure_live(Some(provider));
    loader.load_path(&engine, services, 0, &track, false)?;
    if loader.live_id(0).is_none() {
        let note = loader.stem_note(0).unwrap_or("no note").to_owned();
        return Err(AppError::Stems(format!(
            "live stems did not attach: {note}"
        )));
    }
    let separated = wait(|| {
        render();
        engine
            .deck_snapshot(0)
            .is_some_and(|s| s.stems_live == LiveStemState::Ready)
    });
    if !separated {
        return Err(AppError::Smoke("deck 0 never played separated live stems"));
    }
    Ok(state.line())
}

/// Polls `done` until it holds or [`TIMEOUT`] passes.
fn wait(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}
