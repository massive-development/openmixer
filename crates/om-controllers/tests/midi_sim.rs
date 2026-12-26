//! Timed replay of traces through the mock backend: the path a recording takes to stand in for
//! the hardware it came from.

mod support;

use om_controllers::midi::{
    replay_trace_to_mock, select_map, MapCandidate, MapChoice, MidiInputRouter, MidiMap,
    MidiMapper, MidiTrace, MockBackend,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use support::{data_dir, Change, RecordingTarget};

const MAP: &str = r#"{"version":2,"mappings":[
  {"type":"cc","channel":1,"number":7,"target":"mixer.ch0.fader"}]}"#;

struct Rig {
    backend: MockBackend,
    router: MidiInputRouter,
    target: Arc<RecordingTarget>,
}

/// A router with the mock input `device` open and `map` loaded.
fn rig(map: &str, device: &str) -> Rig {
    let target = Arc::new(RecordingTarget::default());
    let mapper = Arc::new(MidiMapper::new());
    mapper.set_target(target.clone());
    mapper.load_from_json(map).expect("map loads");
    let mut backend = MockBackend::new();
    backend.add_input(device);
    let router = MidiInputRouter::new(mapper);
    router.enable(&mut backend, true, &[]).expect("enable");
    Rig {
        backend,
        router,
        target,
    }
}

fn fader_trace(events: &[(f64, u8)]) -> MidiTrace {
    let mut trace = MidiTrace {
        device: "Pad".into(),
        ..MidiTrace::default()
    };
    for &(time, value) in events {
        trace.add(time, vec![0xB0, 7, value]);
    }
    trace
}

#[test]
fn events_arrive_in_order_no_earlier_than_their_times() {
    let rig = rig(MAP, "Pad");
    let trace = fader_trace(&[(-1.0, 0), (0.02, 127), (0.01, 0), (0.04, 127)]);
    rig.router.start_recording();
    let started = Instant::now();
    let sent = replay_trace_to_mock(&trace, &rig.backend, "Pad", &AtomicBool::new(false));
    assert!(started.elapsed() >= Duration::from_millis(40));
    assert_eq!(sent, 4);

    let values: Vec<f64> = rig.target.changes().iter().map(|c| c.value).collect();
    assert_eq!(values, vec![0.0, 1.0, 0.0, 1.0]);
    let heard = rig.router.stop_recording().expect("was recording");
    assert_eq!(heard.device, trace.device);
    assert!(heard.events[1].time >= 0.02);
}

#[test]
fn a_set_stop_flag_injects_nothing() {
    let rig = rig(MAP, "Pad");
    let trace = fader_trace(&[(0.0, 127)]);
    let sent = replay_trace_to_mock(&trace, &rig.backend, "Pad", &AtomicBool::new(true));
    assert_eq!(sent, 0);
    assert!(rig.target.changes().is_empty());
}

#[test]
fn stop_cuts_a_long_gap_short() {
    let rig = rig(MAP, "Pad");
    let trace = fader_trace(&[(0.0, 127), (60.0, 0)]);
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let sent = thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(30));
            stop.store(true, Ordering::Relaxed);
        });
        replay_trace_to_mock(&trace, &rig.backend, "Pad", &stop)
    });
    assert_eq!(sent, 1);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn events_for_a_closed_input_are_not_counted() {
    let rig = rig(MAP, "Pad");
    let trace = fader_trace(&[(0.0, 127)]);
    let sent = replay_trace_to_mock(&trace, &rig.backend, "Other", &AtomicBool::new(false));
    assert_eq!(sent, 0);
}

#[test]
fn the_hardware_fixture_drives_the_map_its_device_selects() {
    let trace = MidiTrace::from_file(&data_dir().join("generic_mixer_sim_trace.json")).unwrap();
    assert_eq!(trace.device_name(), "Generic 4 Channel Mixer");

    let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/controllers");
    let map = fs::read_to_string(shipped.join("generic_2deck_4ch_mixer.json")).unwrap();
    let candidate = MapCandidate {
        id: "mixer".into(),
        device: MidiMap::parse(&map).unwrap().device,
    };
    assert_eq!(
        select_map(trace.device_name(), &[candidate]),
        MapChoice::Match("mixer".into())
    );

    let rig = rig(&map, trace.device_name());
    let sent = replay_trace_to_mock(
        &trace,
        &rig.backend,
        trace.device_name(),
        &AtomicBool::new(false),
    );
    assert_eq!(sent, trace.events.len());

    let change = |id: &str, value| Change {
        id: id.into(),
        value,
    };
    assert_eq!(
        rig.target.changes(),
        vec![
            change("mixer.ch0.fader", 0.0),
            change("mixer.ch0.fader", 1.0),
            change("mixer.ch1.fader", 0.0),
            change("mixer.ch0.pfl", 1.0),
            change("mixer.ch0.pfl", 0.0),
            change("deck.0.play", 1.0),
            change("mixer.crossfader", 1.0),
        ]
    );
}
