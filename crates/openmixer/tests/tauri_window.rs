//! The Tauri trial window (ADR 0009): `--ui=tauri --mock-device --smoke` opens the window, waits for
//! the front end's first snapshot packet and its `ready`, and exits 0. Needs a display (WSLg, or `xvfb-run` in CI) and the built
//! front end (`npm run build` in `crates/om-ui-tauri/web`).
#![cfg(feature = "gui-tauri")]

use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// Runs the binary on its own preferences file, forced onto X11 the way the docs run windows on WSL.
fn run_openmixer(args: &[&str]) -> Output {
    let prefs = tempfile::tempdir().expect("tempdir");
    Command::new(env!("CARGO_BIN_EXE_openmixer"))
        .args(args)
        .env("WAYLAND_DISPLAY", "")
        .env("OPENMIXER_PREFS", prefs.path().join("preferences.json"))
        .env_remove("OPENMIXER_THEME")
        .output()
        .expect("failed to run openmixer binary")
}

#[test]
fn tauri_window_smoke() {
    let out = run_openmixer(&["--ui=tauri", "--mock-device", "--smoke"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tauri smoke ok"), "stdout was: {stdout}");
}

/// The front end calls `ready` only after a snapshot packet with the right magic arrived, and the
/// demo library loads its decks on the control thread meanwhile.
#[test]
fn tauri_stream_smoke() {
    let out = run_openmixer(&["--ui=tauri", "--mock-device", "--demo-library", "--smoke"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tauri smoke ok"), "stdout was: {stdout}");
}

/// In a smoke run with a library the front end waits for deck A's track, sends `deck0.play`
/// through `control` and awaits it before `ready`; the binary then fails unless the engine reports
/// deck A playing.
#[test]
fn tauri_control_round_trip() {
    let out = run_openmixer(&["--ui=tauri", "--mock-device", "--demo-library", "--smoke"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("tauri control round trip ok"),
        "stdout was: {stdout}"
    );
}

/// A bad `--settings` tab fails before opening a window, naming the accepted tabs.
#[test]
fn tauri_settings_flag_rejects_an_unknown_tab() {
    let out = run_openmixer(&["--settings=nosuchtab", "--mock-device", "--smoke"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unknown settings tab"),
        "stderr was: {stderr}"
    );
}

/// A smoke run without `--mock-device` still never opens a sound card: it runs on the mock.
#[test]
fn tauri_smoke_runs_silent_without_the_mock_flag() {
    let out = run_openmixer(&["--ui=tauri", "--smoke"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("no audio device"), "stderr was: {stderr}");
}

/// At the documented minimum size the library keeps its search row and at least four tracks, and
/// the deck panel's cue pads, loop row and transport neither overlap nor run under it.
#[test]
fn tauri_layout_fits_the_minimum_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let layout = dir.path().join("layout.json");
    let mut app = Command::new(env!("CARGO_BIN_EXE_openmixer"))
        .args([
            "--mock-device",
            "--demo-library",
            "--ui-window-size=1280x720",
        ])
        .arg(format!("--ui-drive-out={}", layout.display()))
        .env("WAYLAND_DISPLAY", "")
        .env("OPENMIXER_PREFS", dir.path().join("preferences.json"))
        .env_remove("OPENMIXER_THEME")
        .spawn()
        .expect("failed to run openmixer binary");
    let written = wait_for(&layout, &mut app);
    let _ = app.kill();
    let _ = app.wait();
    let map: serde_json::Value =
        serde_json::from_str(&written.expect("no layout map")).expect("layout map");
    let edges = |key: &str| {
        let rect = &map["controls"][key];
        let at = |field: &str| rect[field].as_f64().unwrap_or_else(|| panic!("no {key}"));
        (at("y"), at("y") + at("height"))
    };
    assert_eq!(map["viewport"]["height"].as_f64(), Some(720.0));
    let (band_top, band_bottom) = edges("library.band");
    // The search row, the status line, the column titles and four 26 px tracks.
    assert!(band_bottom - band_top >= 200.0, "{band_top}..{band_bottom}");
    assert!(band_bottom <= 720.5, "the library ends at {band_bottom}");
    assert!(edges("deck0.hotcue4").1 <= edges("deck0.loop.1").0 + 0.5);
    assert!(edges("deck0.loop.1").1 <= edges("deck0.keylock").0 + 0.5);
    assert!(edges("deck0.keylock").1 <= edges("deck0.play").0 + 0.5);
    assert!(edges("deck0.play").1 <= band_top + 0.5);
}

/// The file at `path` once the window wrote it; `None` when the app left or 60 s passed.
fn wait_for(path: &std::path::Path, app: &mut std::process::Child) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path) {
            return Some(text);
        }
        if matches!(app.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// SIGTERM (logout, `kill`) leaves through the normal exit, not by the default signal action.
#[cfg(unix)]
#[test]
fn tauri_window_exits_cleanly_on_sigterm() {
    let dir = tempfile::tempdir().expect("tempdir");
    let layout = dir.path().join("layout.json");
    let mut app = Command::new(env!("CARGO_BIN_EXE_openmixer"))
        .args(["--mock-device", "--demo-library"])
        .arg(format!("--ui-drive-out={}", layout.display()))
        .env("WAYLAND_DISPLAY", "")
        .env("OPENMIXER_PREFS", dir.path().join("preferences.json"))
        .spawn()
        .expect("failed to run openmixer binary");
    let ready = wait_for(&layout, &mut app).is_some();
    let sent = Command::new("kill")
        .args(["-TERM", &app.id().to_string()])
        .status();
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        match app.try_wait().expect("wait") {
            Some(status) => break Some(status),
            None if Instant::now() > deadline => break None,
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let _ = app.kill();
    assert!(ready && sent.is_ok_and(|s| s.success()), "window not ready");
    assert!(status.is_some_and(|s| s.success()), "ended with {status:?}");
}
