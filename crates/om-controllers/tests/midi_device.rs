//! Device layer over the mock backend: selection, hot-plug, recording, and output pairing. No
//! hardware is opened; the mock delivers injected bytes exactly as a controller would.

mod support;

use om_controllers::midi::{
    MidiFeedback, MidiInputRouter, MidiMapper, MidiOutputRouter, MidiOutputSink, MockBackend,
};
use std::sync::Arc;
use support::{FakeState, RecordingTarget};

const MAP: &str = r#"{"version":2,"mappings":[
  {"type":"cc","channel":1,"number":7,"target":"mixer.ch0.fader"}],
  "outputs":[{"source":"deck.0.play","type":"note","channel":1,"number":36}]}"#;

fn mapper() -> (Arc<MidiMapper>, Arc<RecordingTarget>) {
    let target = Arc::new(RecordingTarget::default());
    let mapper = Arc::new(MidiMapper::new());
    mapper.set_target(target.clone());
    mapper.load_from_json(MAP).expect("map loads");
    (mapper, target)
}

#[test]
fn enabled_input_routes_injected_bytes_into_the_mapper() {
    let (mapper, target) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    let report = router.enable(&mut backend, true, &[]).expect("enable");
    assert_eq!(report.opened, 1);
    assert!(report.failed.is_empty());

    assert!(backend.inject("Pad", &[0xB0, 7, 127]));
    assert!((target.last("mixer.ch0.fader") - 1.0).abs() < 1e-9);
}

#[test]
fn selection_by_id_opens_only_the_chosen_inputs() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    backend.add_device("Deck");

    assert_eq!(
        router
            .enable(&mut backend, false, &["Other".into()])
            .unwrap()
            .opened,
        0
    );
    assert!(router.open_ids().is_empty());
    assert_eq!(
        router
            .enable(&mut backend, false, &["Deck".into()])
            .unwrap()
            .opened,
        1
    );
    assert_eq!(router.open_ids(), vec!["Deck".to_owned()]);
    assert!(!backend.inject("Pad", &[0xB0, 7, 1]), "Pad is not open");
}

#[test]
fn hot_plug_opens_new_selected_inputs_and_closes_removed_ones() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    router.enable(&mut backend, true, &[]).unwrap();

    backend.add_device("Deck");
    assert!(
        router.refresh(&mut backend).unwrap(),
        "a new device is a change"
    );
    let mut open = router.open_ids();
    open.sort();
    assert_eq!(open, vec!["Deck".to_owned(), "Pad".to_owned()]);

    backend.remove_device("Pad");
    assert!(router.refresh(&mut backend).unwrap());
    assert_eq!(router.open_ids(), vec!["Deck".to_owned()]);
    assert!(!backend.is_open("Pad"));

    assert!(
        !router.refresh(&mut backend).unwrap(),
        "no change, nothing to do"
    );
}

#[test]
fn a_replug_between_two_polls_reopens_the_input() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    router.enable(&mut backend, true, &[]).unwrap();
    router.refresh(&mut backend).unwrap();

    backend.replug("Pad");
    assert!(
        !backend.inject("Pad", &[0xB0, 7, 1]),
        "the old link is dead"
    );
    assert!(router.refresh(&mut backend).unwrap());
    assert!(backend.inject("Pad", &[0xB0, 7, 1]));
}

#[test]
fn an_input_that_did_not_open_is_tried_again() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    router.enable(&mut backend, true, &[]).unwrap();
    router.refresh(&mut backend).unwrap();

    backend.add_device("Deck");
    backend.set_busy("Deck", true);
    router.refresh(&mut backend).unwrap();
    assert_eq!(router.open_ids(), vec!["Pad".to_owned()]);
    backend.set_busy("Deck", false);
    assert!(
        router.refresh(&mut backend).unwrap(),
        "retried with the same port list"
    );
    assert!(backend.is_open("Deck"));
    assert!(!router.refresh(&mut backend).unwrap(), "nothing left to do");
}

#[test]
fn disable_all_closes_every_input() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    router.enable(&mut backend, true, &[]).unwrap();
    router.disable_all();
    assert!(router.open_ids().is_empty());
    assert!(!backend.is_open("Pad"));
}

#[test]
fn recording_captures_the_bytes_that_were_routed() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    router.enable(&mut backend, true, &[]).unwrap();

    router.start_recording();
    backend.inject("Pad", &[0xB0, 7, 64]);
    backend.inject("Pad", &[0xB0, 7, 65]);
    let trace = router.stop_recording().expect("was recording");
    assert_eq!(trace.events.len(), 2);
    assert_eq!(trace.events[1].bytes, vec![0xB0, 7, 65]);
    assert!(router.stop_recording().is_none());
}

#[test]
fn recording_names_the_device_it_heard() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_input("Generic Mixer");
    router.enable(&mut backend, true, &[]).unwrap();

    router.start_recording();
    // Bytes from no port leave the device unknown until a device speaks.
    router.handle_incoming(&[0xB0, 7, 1]);
    assert!(backend.inject("Generic Mixer", &[0xB0, 7, 64]));
    let trace = router.stop_recording().expect("was recording");
    assert_eq!(trace.events.len(), 2);
    assert_eq!(trace.device, "Generic Mixer");
}

#[test]
fn a_hot_plugged_input_is_named_in_the_recording() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    router.enable(&mut backend, true, &[]).unwrap();
    backend.add_input("Late Pad");
    router.refresh(&mut backend).unwrap();

    router.start_recording();
    assert!(backend.inject("Late Pad", &[0xB0, 7, 64]));
    let trace = router.stop_recording().expect("was recording");
    assert_eq!(trace.device, "Late Pad");
}

#[test]
fn outputs_pair_with_enabled_inputs_and_carry_feedback() {
    let (mapper, _) = mapper();
    let state = Arc::new(FakeState::default());
    state.set("deck.0.play", 1.0);
    let mut feedback = MidiFeedback::new(state, mapper, None);

    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    backend.add_device("Other");
    let router = Arc::new(MidiOutputRouter::new());
    assert_eq!(
        router
            .open_paired_with(&mut backend, &["Pad".into()], false)
            .unwrap(),
        1
    );
    assert_eq!(router.num_open(), 1);

    let sink: Arc<dyn MidiOutputSink> = router.clone();
    feedback.set_sink(Some(sink));
    assert_eq!(feedback.update(), 1);
    assert_eq!(backend.sent("Pad"), vec![vec![0x90, 36, 127]]);
    assert!(backend.sent("Other").is_empty());

    router.close_all();
    assert_eq!(router.num_open(), 0);
}

#[test]
fn mock_backend_reports_refresh_changes_once() {
    let mut backend = MockBackend::new();
    use om_controllers::midi::MidiBackend;
    assert!(
        backend.refresh().unwrap(),
        "the first refresh reports the list"
    );
    assert!(!backend.refresh().unwrap());
    backend.add_output("Pad");
    assert!(backend.refresh().unwrap());
}

const ECHO_MAP: &str = r#"{"version":2,"mappings":[
  {"type":"note","number":36,"target":"deck.0.play","mode":"toggle"}]}"#;

#[test]
fn feedback_echo_on_a_paired_input_is_ignored_only_inside_the_window() {
    use om_controllers::midi::{EchoGuard, ECHO_WINDOW};
    use std::time::Duration;

    let target = Arc::new(RecordingTarget::default());
    let mapper = Arc::new(MidiMapper::new());
    mapper.set_target(target.clone());
    mapper.load_from_json(ECHO_MAP).expect("map loads");

    let echo = Arc::new(EchoGuard::new());
    let router = MidiInputRouter::with_echo(Arc::clone(&mapper), Arc::clone(&echo));
    let output = MidiOutputRouter::with_echo(echo);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    let ids = ["Pad".to_owned()];
    router.enable(&mut backend, false, &ids).expect("enable");
    output
        .open_paired_with(&mut backend, &ids, false)
        .expect("outputs open");

    // Feedback lights the LED on the paired output (note 36 on).
    output.send(&[0x90, 36, 127]);
    assert_eq!(backend.sent("Pad"), vec![vec![0x90, 36, 127]]);

    // The controller sends the same message back at once: an echo, not a press.
    assert!(backend.inject("Pad", &[0x90, 36, 127]));
    assert!(target.changes().is_empty(), "an echo is not routed");

    // The same bytes after the window are a real press.
    std::thread::sleep(ECHO_WINDOW + Duration::from_millis(50));
    assert!(backend.inject("Pad", &[0x90, 36, 127]));
    assert_eq!(
        target.changes().len(),
        1,
        "a press after the window is routed"
    );
}

#[test]
fn two_identical_controllers_each_open_once() {
    let (mapper, target) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    backend.add_device("Pad");

    let report = router.enable(&mut backend, true, &[]).unwrap();
    assert_eq!((report.opened, report.failed.len()), (2, 0));
    assert_eq!(router.open_ids(), ["Pad", "Pad #2"]);
    assert!(
        backend.inject("Pad #2", &[0xB0, 7, 127]),
        "the second is heard"
    );
    assert!((target.last("mixer.ch0.fader") - 1.0).abs() < 1e-9);

    // Unplugging the first renames the second to the plain id.
    router.refresh(&mut backend).unwrap();
    backend.remove_device("Pad");
    assert!(router.refresh(&mut backend).unwrap());
    assert_eq!(router.open_ids(), ["Pad"]);
    assert!(backend.inject("Pad", &[0xB0, 7, 0]));
}

#[test]
fn the_second_of_two_identical_controllers_can_be_selected_alone() {
    let (mapper, _) = mapper();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    backend.add_device("Pad");
    router
        .enable(&mut backend, false, &["Pad #2".into()])
        .unwrap();
    assert_eq!(router.open_ids(), ["Pad #2"]);
}

const HELD_MAP: &str = r#"{"version":2,"mappings":[
  {"type":"note","number":1,"target":"deck.0.cue","mode":"button"},
  {"type":"cc","number":2,"target":"deck.1.cue","mode":"button"},
  {"type":"note","number":3,"target":"deck.0.play","mode":"toggle"},
  {"type":"cc","number":4,"target":"mixer.ch0.fader"}]}"#;

#[test]
fn unplugging_releases_held_buttons_and_nothing_else() {
    let (mapper, target) = mapper();
    mapper.load_from_json(HELD_MAP).unwrap();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    router.enable(&mut backend, true, &[]).unwrap();
    router.refresh(&mut backend).unwrap();
    for message in [
        [0x90, 1, 100],
        [0xB0, 2, 127],
        [0x90, 3, 100],
        [0xB0, 4, 90],
    ] {
        assert!(backend.inject("Pad", &message));
    }
    let fader = target.last("mixer.ch0.fader");

    backend.remove_device("Pad");
    router.refresh(&mut backend).unwrap();
    assert_eq!(target.last("deck.0.cue"), 0.0);
    assert_eq!(target.last("deck.1.cue"), 0.0);
    assert_eq!(target.last("deck.0.play"), 1.0, "a toggle stays");
    assert_eq!(target.last("mixer.ch0.fader"), fader, "a fader stays");
}

#[test]
fn a_button_released_before_the_unplug_is_not_released_again() {
    let (mapper, target) = mapper();
    mapper.load_from_json(HELD_MAP).unwrap();
    let router = MidiInputRouter::new(mapper);
    let mut backend = MockBackend::new();
    backend.add_device("Pad");
    router.enable(&mut backend, true, &[]).unwrap();
    backend.inject("Pad", &[0x90, 1, 100]);
    backend.inject("Pad", &[0x80, 1, 0]);
    let sent = target.count("deck.0.cue");
    router.disable_all();
    assert_eq!(target.count("deck.0.cue"), sent);
}
