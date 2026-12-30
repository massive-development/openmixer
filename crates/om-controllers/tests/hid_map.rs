//! Report map parsing, input decoding, bindings and learn, without hardware.

use om_controllers::hid::{HidMap, HidMapper};
use om_controllers::mapping::{LearnRequest, LearnType, MapMode};
use om_core::ParameterTarget;
use std::sync::{Arc, Mutex};

const MAP: &str = include_str!("../../../fixtures/controllers/hid/test_map.json");

#[derive(Default)]
struct Recorder(Mutex<Vec<(String, f64)>>);

impl ParameterTarget for Recorder {
    fn set_parameter(&self, id: &str, value: f64) -> bool {
        self.0.lock().unwrap().push((id.to_owned(), value));
        true
    }
}

impl Recorder {
    fn take(&self) -> Vec<(String, f64)> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

fn rig() -> (HidMapper, Arc<Recorder>) {
    let mapper = HidMapper::new(HidMap::parse(MAP).unwrap()).unwrap();
    let recorder = Arc::new(Recorder::default());
    mapper.set_target(recorder.clone());
    (mapper, recorder)
}

/// Report 1: buttons, a 12-bit fader, a 4-bit counter.
fn report(buttons: u8, fader: u16, counter: u8) -> [u8; 6] {
    let [low, high] = fader.to_le_bytes();
    [1, buttons, low, high, counter, 0]
}

fn set(id: &str, value: f64) -> (String, f64) {
    (id.to_owned(), value)
}

#[test]
fn a_map_round_trips_through_json() {
    let map = HidMap::parse(MAP).unwrap();
    assert_eq!(HidMap::parse(&map.to_json()).unwrap(), map);
}

#[test]
fn bad_maps_are_rejected_with_a_reason() {
    let cases = [
        (r#""version": 1,"#, r#""version": 2,"#, "version"),
        (
            r#""byte": 4, "bits": 4"#,
            r#""byte": 5, "bits": 12"#,
            "does not fit",
        ),
        (
            r#""name": "cue_a", "#,
            r#""name": "play_a", "#,
            "duplicate control",
        ),
        (
            r#""byte": 1, "bit": 0"#,
            r#""byte": 0, "bit": 0"#,
            "report id",
        ),
        (r#""max": 4095"#, r#""max": 9000"#, "min < max"),
        (
            r#""control": "cue_a""#,
            r#""control": "nope""#,
            "unknown control",
        ),
        (
            r#""mode": "toggle""#,
            r#""mode": "absolute""#,
            "does not fit this control",
        ),
        (
            r#""mode": "toggle""#,
            r#""mode": "absolute14""#,
            "does not fit this control",
        ),
        (
            r#""report": 128, "byte": 1"#,
            r#""report": 9, "byte": 1"#,
            "unknown output report",
        ),
        (
            r#""byte": 2, "bit": 3"#,
            r#""byte": 4, "bit": 3"#,
            "outside",
        ),
        (r#""bit": 1 },"#, r#""bitt": 1 },"#, "unknown field"),
        (r#""vendorId": "0x1234""#, r#""vendorId": "1234""#, "0x1234"),
    ];
    for (from, to, reason) in cases {
        assert!(MAP.contains(from), "{from}");
        let error = HidMap::parse(&MAP.replacen(from, to, 1))
            .unwrap_err()
            .to_string();
        assert!(error.contains(reason), "{to}: {error}");
    }
}

#[test]
fn buttons_toggle_and_hold_like_midi_notes() {
    let (mapper, seen) = rig();
    let mut decoder = mapper.decoder();
    mapper.handle_report(&mut decoder, &report(0, 0, 0));
    mapper.handle_report(&mut decoder, &report(0b11, 0, 0));
    mapper.handle_report(&mut decoder, &report(0, 0, 0));
    mapper.handle_report(&mut decoder, &report(0b01, 0, 0));
    assert_eq!(
        seen.take(),
        [
            set("deck.0.play", 1.0),
            set("deck.0.cue", 1.0),
            set("deck.0.cue", 0.0),
            set("deck.0.play", 0.0),
        ]
    );
}

#[test]
fn a_button_held_in_the_first_report_is_a_press_and_resting_controls_are_not() {
    let (mapper, seen) = rig();
    let mut decoder = mapper.decoder();
    mapper.handle_report(&mut decoder, &report(0b01, 4095, 7));
    assert_eq!(seen.take(), [set("deck.0.play", 1.0)]);
}

#[test]
fn axes_scale_to_the_range_and_encoders_count_across_the_wrap() {
    let (mapper, seen) = rig();
    let mut decoder = mapper.decoder();
    mapper.handle_report(&mut decoder, &report(0, 0, 14));
    mapper.handle_report(&mut decoder, &report(0, 4095, 1));
    mapper.handle_report(&mut decoder, &report(0, 4095, 15));
    assert_eq!(
        seen.take(),
        [
            set("mixer.crossfader", 1.0),
            set("test.browse", 53.0),
            set("test.browse", 51.0),
        ]
    );
}

#[test]
fn short_and_unknown_reports_are_ignored() {
    let (mapper, seen) = rig();
    let mut decoder = mapper.decoder();
    mapper.handle_report(&mut decoder, &report(0, 0, 0));
    assert_eq!(mapper.handle_report(&mut decoder, &[1, 0xFF]), 0);
    assert_eq!(mapper.handle_report(&mut decoder, &[2, 3, 0, 0, 0, 0]), 0);
    assert_eq!(mapper.handle_report(&mut decoder, &[]), 0);
    assert!(seen.take().is_empty());
}

#[test]
fn learn_takes_the_next_moved_control_and_replaces_conflicts() {
    let (mapper, seen) = rig();
    let mut decoder = mapper.decoder();
    mapper.handle_report(&mut decoder, &report(0, 1000, 0));
    seen.take();

    mapper.arm_learn(LearnRequest::for_target("mixer.ch0.fader"));
    // Jitter does not bind, a real move does.
    mapper.handle_report(&mut decoder, &report(0, 1003, 0));
    mapper.handle_report(&mut decoder, &report(0, 1006, 0));
    assert!(mapper.is_learning());
    mapper.handle_report(&mut decoder, &report(0, 2000, 0));
    assert!(!mapper.is_learning());
    assert!(seen.take().is_empty(), "the learned move is not forwarded");

    let map = mapper.snapshot();
    let bound: Vec<_> = map
        .mappings
        .iter()
        .filter(|m| m.control == "cross")
        .collect();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].target, "mixer.ch0.fader");
    assert_eq!(bound[0].mode, Some(MapMode::Absolute));
    HidMap::parse(&map.to_json()).unwrap();
}

#[test]
fn learn_stays_armed_for_a_control_that_cannot_do_the_requested_type() {
    let (mapper, _) = rig();
    let mut decoder = mapper.decoder();
    mapper.handle_report(&mut decoder, &report(0, 0, 0));
    let mut request = LearnRequest::new("deck.1.play");
    request.learn_type = LearnType::Toggle;
    mapper.arm_learn(request);
    mapper.handle_report(&mut decoder, &report(0, 0, 3));
    assert!(mapper.is_learning());
    mapper.handle_report(&mut decoder, &report(0b01, 0, 3));
    assert!(!mapper.is_learning());
    mapper.cancel_learn();
}

#[test]
fn an_axis_rests_on_the_detent_of_the_control_it_drives() {
    let json = MAP.replace(
        r#""target": "mixer.crossfader""#,
        r#""target": "mixer.ch0.trim", "max": 4"#,
    );
    let mapper = HidMapper::new(HidMap::parse(&json).unwrap()).unwrap();
    let seen = Arc::new(Recorder::default());
    mapper.set_target(seen.clone());
    let mut decoder = mapper.decoder();
    for fader in [0, 2047, 4095, 0] {
        mapper.handle_report(&mut decoder, &report(0, fader, 0));
    }
    let trim = "mixer.ch0.trim";
    assert_eq!(
        seen.take(),
        [set(trim, 1.0), set(trim, 4.0), set(trim, 0.0)]
    );
}
