//! Which device is opened, with how many channels, and where the cue can go. Fake backends only.

mod support;

use om_audio::{open_channels, OutputRouter};
use om_ui::settings::AudioSettingsModel;
use openmixer::audio_settings::SharedOutput;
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
        assert_eq!(open_channels(&format!("alsa:{server}"), 2, 64), 2, "{server}");
    }
    assert_eq!(open_channels("alsa:hw:CARD=1,DEV=0", 2, 4), 4);
    assert_eq!(open_channels("coreaudio:BuiltIn", 2, 10), 10);
    assert_eq!(open_channels("wasapi:{0.0.0}", 2, 6), 6);
}
