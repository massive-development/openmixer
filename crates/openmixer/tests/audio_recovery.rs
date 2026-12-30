//! Devices that refuse to open or to start: the engine must survive all of them. The backend is a
//! fake over `MockAudioDevice`, so nothing reaches a sound card.

mod support;

use om_ui::settings::AudioSettingsModel;
use openmixer::audio_settings::{Current, SharedOutput};
use openmixer::composition::AppComposition;
use openmixer::startup::{start_or_stay_silent, OpenedOutput};
use support::{Engine, FakeBackend};

/// What the fake devices open with when no count is asked for, below their maximum of 8.
const DEFAULT_CHANNELS: u16 = 2;
/// The fake cards.
const DEVICES: [&str; 3] = ["First", "Second", "Third"];

/// The default device running a fresh engine.
fn running() -> (FakeBackend, SharedOutput, Engine) {
    let backend = FakeBackend::default();
    let output = backend.output();
    let engine = Engine::default();
    output.lock().start_up("").expect("opens");
    output
        .lock()
        .start(Box::new(engine.clone()))
        .expect("starts");
    assert!(engine.is_rendering());
    (backend, output, engine)
}

#[test]
fn a_device_that_will_not_start_gives_the_engine_back_to_the_previous_one() {
    let (backend, mut output, engine) = running();
    backend.refuse(&[], &["Second"]);

    let error = output.set_output_device("Second").expect_err("refused");

    assert!(error.to_string().contains("Second will not start"));
    assert_eq!(output.output_device(), "First");
    assert!(engine.is_rendering(), "the same engine runs again");
    assert_eq!(engine.releases(), 0);
}

#[test]
fn the_engine_waits_out_two_failures_and_runs_on_a_third_choice() {
    let (backend, mut output, engine) = running();
    backend.refuse(&["First"], &["Second"]);

    let error = output.set_output_device("Second").expect_err("refused");
    assert!(error.to_string().contains("restoring the previous setup"));
    assert_eq!(output.output_device(), "", "nothing is open");
    assert_eq!(output.lock().stats().sample_rate, 0.0);
    assert_eq!(engine.releases(), 0, "the engine is kept");

    output.set_output_device("Third").expect("opens");
    assert!(engine.is_rendering());
    assert_eq!(engine.releases(), 0);
}

#[test]
fn the_engine_is_released_once_when_the_output_ends() {
    let (_backend, output, engine) = running();
    output.lock().shutdown();
    assert_eq!(engine.releases(), 1);
    drop(output);
    assert_eq!(engine.releases(), 1);
}

#[test]
fn a_kept_engine_is_released_when_the_output_is_dropped() {
    let (backend, mut output, engine) = running();
    backend.refuse(&["First", "Second"], &[]);
    output.set_output_device("Second").expect_err("refused");
    drop(output);
    assert_eq!(engine.releases(), 1);
}

#[test]
fn a_second_start_is_refused_and_leaves_the_running_engine() {
    let (_backend, output, engine) = running();
    let error = output
        .lock()
        .start(Box::new(Engine::default()))
        .expect_err("already running");
    assert!(error.to_string().contains("already running"));
    assert!(engine.is_rendering());
}

#[test]
fn a_first_start_stores_the_channels_the_device_opened_with() {
    let (_backend, output, _engine) = running();
    let stored = Current::decode(&output.state_string()).expect("state");
    assert_eq!(stored.channels, DEFAULT_CHANNELS);
    assert_eq!(output.output_channels(), usize::from(DEFAULT_CHANNELS));
}

#[test]
fn a_stored_count_of_zero_channels_recovers_on_the_same_device() {
    let backend = FakeBackend::default();
    let output = backend.output();
    let stored = Current {
        host: "Fake".to_owned(),
        device: "Second".to_owned(),
        device_id: String::new(),
        sample_rate: 44_100,
        buffer_size: 512,
        channels: 0,
    };

    output.lock().start_up(&stored.encode()).expect("opens");

    let now = output.lock().current().cloned().expect("open");
    let expected = Current {
        channels: 8, // the card's own count, from the list
        device_id: "Second".to_owned(),
        ..stored
    };
    assert_eq!(now, expected);
}

/// The window's launch: the app's own engine on an output whose default device will not start.
fn launch(
    backend: &FakeBackend,
    must_sound: bool,
) -> Result<(SharedOutput, Option<String>), String> {
    backend.refuse(&[], &["First"]);
    let dir = tempfile::tempdir().expect("tempdir");
    let mut composition = AppComposition::new(&dir.path().join("preferences.json"), None);
    let audio = composition.take_audio().expect("audio side");
    let output = backend.output();
    output.lock().start_up("").expect("the device opens");
    let opened = OpenedOutput {
        output,
        banner: None,
        started_with: None,
    };
    start_or_stay_silent(&mut composition, opened, audio, must_sound).map_err(|e| e.to_string())
}

#[test]
fn a_failed_start_at_launch_keeps_the_app_up_and_says_why() {
    let backend = FakeBackend::default();

    let (mut output, banner) = launch(&backend, false).expect("the window opens");

    let banner = banner.expect("a banner");
    assert!(banner.contains("First will not start"), "{banner}");
    assert!(output.lock().device().is_none());
    assert_eq!(output.output_devices().len(), DEVICES.len());
    output.set_output_device("Second").expect("opens");
    assert!(output.lock().device().is_some_and(|d| d.is_running()));
}

#[test]
fn a_check_fails_when_its_device_will_not_start() {
    let error = launch(&FakeBackend::default(), true)
        .err()
        .expect("a check needs sound");
    assert!(error.contains("First will not start"), "{error}");
}
