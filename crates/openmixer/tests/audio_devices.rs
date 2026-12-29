//! Which device is opened, with how many channels, and where the cue can go. Fake backends only.

mod support;

use om_audio::{open_channels, OutputRouter};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_ui::preferences::Preferences;
use om_ui::settings::{AudioSettingsModel, AudioSettingsPage};
use openmixer::audio_settings::SharedOutput;
use openmixer::composition::AppComposition;
use openmixer::startup::{mock_output, open_on, start_or_stay_silent, OpenedOutput};
use std::time::Duration;
use support::{card, Engine, FakeBackend};

const SERVER: &str = "Default ALSA Output (currently PipeWire Media Server)";

/// A sound server: two channels of its own, eight accepted. The default goes by a name that is in
/// no list, as cpal's ALSA default does.
fn sound_server() -> FakeBackend {
    FakeBackend::with(
        vec![card("alsa:pipewire", SERVER, 8)],
        Some(card("alsa:default", "Default Audio Device", 8)),
    )
}

/// What each output of the open device carries for one block, with the pairs as they are set.
fn routed(output: &SharedOutput) -> Vec<f32> {
    let pairs = output.lock().pairs();
    let mut router = OutputRouter::with_pairs(&pairs);
    router.prepare(8);
    let mut buffers = vec![vec![0.0_f32; 8]; output.lock().output_channels()];
    let mut outs: Vec<&mut [f32]> = buffers.iter_mut().map(Vec::as_mut_slice).collect();
    router.process(&mut Engine::default(), &mut outs, 8);
    buffers.iter().map(|b| b[0]).collect()
}

#[test]
fn the_default_output_opens_although_its_name_is_not_listed() {
    let backend = sound_server();
    let output = backend.output();

    output.lock().start_up("").expect("the default opens");

    assert_eq!(output.output_device(), "Default Audio Device");
    assert_eq!(backend.host().requests[0].device, None, "not by name");
}

#[test]
fn a_sound_server_opens_its_own_channel_count_and_keeps_the_cue_out_of_the_speakers() {
    let backend = sound_server();
    let mut output = backend.output();
    output.lock().start_up("").expect("opens");
    output.lock().pairs().set_cue_pair(1);
    assert_eq!(routed(&output), [1.0, 2.0]);

    // A change reopens by the listed name, which used to ask for every channel it accepts.
    output.set_output_device(SERVER).expect("opens");
    output.set_sample_rate(44_100).expect("reopens");

    assert_eq!(output.output_channels(), 2);
    assert_eq!(routed(&output), [1.0, 2.0], "no cue, no spare pairs");
}

#[test]
fn a_stored_channel_count_the_server_made_up_is_not_asked_for_again() {
    let output = sound_server().output();
    let stored = format!(
        r#"{{"host":"Fake","device":"{SERVER}","sampleRate":48000,"bufferSize":256,"channels":8}}"#
    );

    output.lock().start_up(&stored).expect("opens");

    assert_eq!(output.output_channels(), 2);
}

#[test]
fn a_card_with_a_cue_pair_gets_it() {
    let backend = FakeBackend::default();
    let mut output = backend.output();
    output.lock().start_up("").expect("opens");

    output.set_output_device("Second").expect("opens");
    output.lock().pairs().set_cue_pair(1);

    assert_eq!(routed(&output), [1.0, 2.0, 3.0, 4.0, 0.0, 0.0, 0.0, 0.0]);
}

#[test]
fn only_a_direct_card_is_trusted_with_its_maximum_on_alsa() {
    for server in ["default", "pipewire", "pulse", "sysdefault:CARD=PCH"] {
        assert_eq!(
            open_channels(&format!("alsa:{server}"), 2, 64),
            2,
            "{server}"
        );
    }
    assert_eq!(open_channels("alsa:hw:CARD=1,DEV=0", 2, 4), 4);
    assert_eq!(open_channels("coreaudio:BuiltIn", 2, 10), 10);
    assert_eq!(open_channels("wasapi:{0.0.0}", 2, 6), 6);
}

/// The window's launch with the app's own engine and `stored` as the device preference.
fn launch(
    backend: &FakeBackend,
    stored: &str,
) -> (
    AppComposition,
    SharedOutput,
    Option<String>,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut composition = AppComposition::new(&dir.path().join("preferences.json"), None);
    composition.prefs.audio.device_state = stored.to_owned();
    let audio = composition.take_audio().expect("audio side");
    let opened: OpenedOutput = open_on(Box::new(backend.clone()), stored);
    let (output, banner) =
        start_or_stay_silent(&mut composition, opened, audio, false).expect("the window opens");
    (composition, output, banner, dir)
}

fn stored_for(device: &str) -> String {
    format!(
        r#"{{"host":"Fake","device":"{device}","sampleRate":48000,"bufferSize":256,"channels":2}}"#
    )
}

#[test]
fn with_no_device_at_launch_one_chosen_later_plays_the_same_engine() {
    let backend = FakeBackend::with(Vec::new(), None);
    let (_composition, mut output, banner, _dir) = launch(&backend, "");

    assert!(banner.is_some_and(|b| b.starts_with("No sound:")));
    assert_eq!(output.device_type(), "Fake", "the real backend stays");
    assert!(output.lock().device().is_none());

    backend.host().cards.push(card("fake:Late", "Late", 4));
    output.set_output_device("Late").expect("opens");

    // A device only renders if it was given the engine kept from the launch.
    assert!(wait_until(Duration::from_secs(5), DEFAULT_POLL, || {
        output
            .lock()
            .device()
            .is_some_and(|d| d.latency_stats().callback_count > 0)
    }));
}

#[test]
fn a_mock_choice_is_never_stored() {
    let real = stored_for("First");
    let mut prefs = Preferences::default();
    prefs.audio.device_state.clone_from(&real);
    let mut output = mock_output();
    let mut page = AudioSettingsPage::new(&mut prefs, &mut output);

    page.set_output_device("Mock Stereo").expect("opens");
    page.set_sample_rate(48_000).expect("reopens");

    assert_eq!(prefs.audio.device_state, real);
}

#[test]
fn a_fallback_names_both_devices_and_keeps_the_stored_choice() {
    let backend = FakeBackend::default();
    backend.refuse(&["Second"], &[]);
    let stored = stored_for("Second");

    let (composition, output, banner, _dir) = launch(&backend, &stored);

    assert_eq!(banner, None);
    assert_eq!(
        output.lock().notice().as_deref(),
        Some("Second is not available. Using First.")
    );
    assert_eq!(composition.prefs.audio.device_state, stored);
    let asked = backend.host().requests.len();
    assert_eq!(asked, 2, "the stored device is not tried a second time");
}

#[test]
fn choosing_a_device_clears_the_fallback_notice() {
    let backend = FakeBackend::default();
    let mut output = backend.output();
    output.lock().start_up(&stored_for("Gone")).expect("opens");
    assert!(output.lock().notice().is_some());

    output.set_output_device("Second").expect("opens");

    assert_eq!(output.lock().notice(), None);
}

#[test]
fn a_mock_setup_stored_by_an_earlier_version_is_ignored_without_a_notice() {
    let output = FakeBackend::default().output();
    let stored = r#"{"host":"Mock","device":"Mock Output","sampleRate":48000,"bufferSize":512,"channels":4}"#;

    output.lock().start_up(stored).expect("opens");

    assert_eq!(output.lock().notice(), None);
}

/// Two identical interfaces, as ALSA lists them.
fn twins() -> FakeBackend {
    FakeBackend::with(
        vec![
            card("alsa:hw:CARD=1,DEV=0", "DJ Interface", 4),
            card("alsa:hw:CARD=2,DEV=0", "DJ Interface", 4),
        ],
        None,
    )
}

#[test]
fn each_of_two_devices_with_one_name_can_be_chosen_and_restored() {
    let backend = twins();
    let mut output = backend.output();
    output.lock().refresh();
    let choices = output.output_devices();
    let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["DJ Interface (hw:1,0)", "DJ Interface (hw:2,0)"]);
    let engine = Engine::default();
    let _ = output.lock().start(Box::new(engine.clone()));

    for choice in &choices {
        output.set_output_device(&choice.id).expect("opens");
        assert_eq!(output.output_device(), choice.id);

        let restored = backend.output();
        restored
            .lock()
            .start_up(&output.state_string())
            .expect("opens");
        assert_eq!(restored.output_device(), choice.id);
        assert_eq!(restored.lock().notice(), None);
    }
    assert!(engine.is_rendering());
}

#[test]
fn a_stored_state_with_only_a_name_still_opens() {
    let output = twins().output();
    let stored = stored_for("DJ Interface");

    output.lock().start_up(&stored).expect("opens");

    assert_eq!(output.output_device(), "alsa:hw:CARD=1,DEV=0");
    assert_eq!(output.lock().notice(), None);
}

#[test]
fn a_refresh_lists_what_was_plugged_in_and_keeps_the_busy_open_device() {
    let backend = FakeBackend::default();
    let output = backend.output();
    output.lock().start_up("").expect("opens");

    // The open card is busy, so it no longer answers a probe.
    backend.host().cards = vec![card("Late", "Late", 4)];
    output.lock().refresh();

    let ids: Vec<String> = output.output_devices().into_iter().map(|c| c.id).collect();
    assert_eq!(ids, ["Late", "First"]);
    assert_eq!(output.output_device(), "First");
    assert_eq!(output.sample_rates(), [44_100, 48_000]);
}

#[test]
fn a_ten_output_card_opens_and_survives_a_settings_change() {
    let mut ten = card("alsa:hw:CARD=1,DEV=0", "Ten", 10);
    ten.default_channels = 10;
    let backend = FakeBackend::with(vec![ten.clone()], Some(ten));
    let mut output = backend.output();
    output.lock().start_up("").expect("opens");

    output.set_sample_rate(44_100).expect("reopens");
    output.set_buffer_size(512).expect("reopens");

    assert_eq!(output.output_channels(), 10);
    output.lock().pairs().set_cue_pair(4);
    let routed = routed(&output);
    assert_eq!(routed[..2], [1.0, 2.0]);
    assert_eq!(routed[2..8], [0.0; 6], "unused outputs stay silent");
    assert_eq!(routed[8..], [3.0, 4.0]);
}
