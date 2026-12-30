//! The shift layer, soft takeover and encoder (delta) targets through the MIDI mapper.

mod support;

use om_controllers::midi::{LearnRequest, LearnType, MidiEvent, MidiMapper};
use om_core::StateReader;
use std::sync::{Arc, Mutex};
use support::RecordingTarget;

const MAP: &str = r#"{"version":2,"mappings":[
  {"type":"note","channel":1,"number":1,"target":"controller.shift"},
  {"type":"note","channel":1,"number":2,"target":"deck.0.cue","mode":"button"},
  {"type":"note","channel":1,"number":2,"target":"deck.0.sync","mode":"button","shift":true},
  {"type":"note","channel":1,"number":3,"target":"deck.0.play","mode":"button"},
  {"type":"cc","channel":1,"number":20,"target":"library.browse","mode":"relative",
   "step":1,"min":-127,"max":127},
  {"type":"cc","channel":1,"number":7,"target":"mixer.ch0.fader","pickup":true}]}"#;

const SHIFT_ON: [u8; 3] = [0x90, 1, 127];
const SHIFT_OFF: [u8; 3] = [0x80, 1, 0];

#[derive(Default)]
struct Fader(Mutex<f64>);

impl StateReader for Fader {
    fn read_state(&self, id: &str) -> Option<f64> {
        (id == "mixer.ch0.fader").then(|| *self.0.lock().unwrap())
    }
}

fn mapper() -> (MidiMapper, Arc<RecordingTarget>, Arc<Fader>) {
    let target = Arc::new(RecordingTarget::default());
    let fader = Arc::new(Fader::default());
    let mapper = MidiMapper::new();
    mapper.set_target(target.clone());
    mapper.set_state_reader(fader.clone());
    mapper.load_from_json(MAP).expect("map loads");
    (mapper, target, fader)
}

#[test]
fn shift_picks_the_other_binding_and_releases_on_the_pressed_layer() {
    let (mapper, target, _) = mapper();
    mapper.handle_message(&[0x90, 2, 100]);
    mapper.handle_message(&[0x80, 2, 0]);
    assert_eq!(target.count("deck.0.cue"), 2);
    assert_eq!(target.count("deck.0.sync"), 0);

    mapper.handle_message(&SHIFT_ON);
    mapper.handle_message(&[0x90, 2, 100]);
    mapper.handle_message(&SHIFT_OFF);
    mapper.handle_message(&[0x80, 2, 0]);
    assert_eq!(target.count("deck.0.sync"), 2, "press and release");
    assert_eq!(target.last("deck.0.sync"), 0.0);
    assert_eq!(target.count("deck.0.cue"), 2);
    assert_eq!(target.count("controller.shift"), 0, "never routed");
}

#[test]
fn a_control_with_nothing_shifted_still_works_while_shift_is_held() {
    let (mapper, target, _) = mapper();
    mapper.handle_message(&SHIFT_ON);
    mapper.handle_message(&[0x90, 3, 100]);
    assert_eq!(target.last("deck.0.play"), 1.0);
}

#[test]
fn learning_with_shift_held_binds_the_shift_layer_and_keeps_the_other() {
    let (mapper, target, _) = mapper();
    let mut request = LearnRequest::for_target("deck.0.hotcue0");
    request.learn_type = LearnType::Button;
    mapper.arm_learn(request);
    mapper.handle_message(&SHIFT_ON);
    assert!(mapper.is_learning(), "shift itself is not learned");
    mapper.handle_message(&[0x90, 3, 100]);
    assert!(!mapper.is_learning());
    let bound = mapper.bindings();
    assert!(bound
        .iter()
        .any(|m| m.target == "deck.0.hotcue0" && m.shift));
    assert!(bound.iter().any(|m| m.target == "deck.0.play" && !m.shift));
    mapper.handle_message(&SHIFT_OFF);
    mapper.handle_message(&[0x90, 3, 100]);
    assert_eq!(target.last("deck.0.play"), 1.0);
}

#[test]
fn a_learned_shift_flag_survives_the_map_file() {
    let (mapper, _, _) = mapper();
    let json = mapper.to_json();
    let again = MidiMapper::new();
    again.load_from_json(&json).unwrap();
    assert_eq!(again.bindings(), mapper.bindings());
}

#[test]
fn soft_takeover_ignores_the_fader_until_it_reaches_the_value() {
    let (mapper, target, fader) = mapper();
    *fader.0.lock().unwrap() = 1.0;
    mapper.handle_message(&[0xB0, 7, 10]);
    mapper.handle_message(&[0xB0, 7, 60]);
    assert_eq!(target.count("mixer.ch0.fader"), 0);
    mapper.handle_message(&[0xB0, 7, 126]);
    assert_eq!(target.count("mixer.ch0.fader"), 1);
}

#[test]
fn an_encoder_sends_its_ticks_not_a_running_total() {
    let (mapper, target, _) = mapper();
    for (value, ticks) in [(65, 1.0), (65, 1.0), (62, -2.0)] {
        mapper.handle_message(&[0xB0, 20, value]);
        assert_eq!(target.last("library.browse"), ticks);
    }
}

#[test]
fn a_knob_on_record_or_broadcast_fires_only_on_a_rising_edge() {
    let (mapper, target, _) = mapper();
    mapper
        .load_from_json(
            r#"{"version":2,"mappings":[
              {"type":"cc","channel":1,"number":30,"target":"record.toggle"},
              {"type":"note","channel":1,"number":31,"target":"broadcast.toggle","mode":"button"}]}"#,
        )
        .unwrap();
    for value in [0, 70, 100, 127, 90] {
        mapper.handle_message(&[0xB0, 30, value]);
    }
    assert_eq!(target.count("record.toggle"), 1);
    mapper.handle_message(&[0xB0, 30, 10]);
    mapper.handle_message(&[0xB0, 30, 100]);
    assert_eq!(target.count("record.toggle"), 2);
    for _ in 0..2 {
        mapper.handle_message(&[0x90, 31, 127]);
        mapper.handle_message(&[0x80, 31, 0]);
    }
    assert_eq!(target.count("broadcast.toggle"), 2, "once per press");
}

/// A held control: a CC button must release it too, and so must an unplug.
#[test]
fn nudge_is_learned_as_a_held_button() {
    for id in ["deck.0.nudge.back", "deck.1.nudge.forward"] {
        assert_eq!(
            LearnRequest::for_target(id).learn_type,
            LearnType::Button,
            "{id}"
        );
    }
}

#[test]
fn unplugging_never_fires_an_inverted_record_button() {
    let (mapper, target, _) = mapper();
    mapper
        .load_from_json(
            r#"{"version":2,"mappings":[{"type":"note","channel":1,"number":40,
                "target":"record.toggle","mode":"button","invert":true}]}"#,
        )
        .unwrap();
    mapper.handle_message(&[0x90, 40, 127]);
    mapper.release(&MidiEvent::from_bytes(&[0x90, 40, 127]).unwrap());
    assert_eq!(target.count("record.toggle"), 0);
}
