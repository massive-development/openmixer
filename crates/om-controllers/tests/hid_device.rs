//! Hot-plug, LED output reports and the capture log, over the mock HID backend.

use om_controllers::hid::{
    run_capture, CaptureEntry, CaptureLog, CaptureWriter, HidBackend, HidDeviceInfo, HidFeedback,
    HidHub, HidMap, HidMapper, MockHidBackend,
};
use om_core::StateReader;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAP: &str = include_str!("../../../fixtures/controllers/hid/test_map.json");

#[derive(Default)]
struct Engine(Mutex<HashMap<String, f64>>);

impl Engine {
    fn set(&self, id: &str, value: f64) {
        self.0.lock().unwrap().insert(id.to_owned(), value);
    }
}

impl StateReader for Engine {
    fn read_state(&self, id: &str) -> Option<f64> {
        self.0.lock().unwrap().get(id).copied()
    }
}

fn device(id: &str, product_id: u16) -> HidDeviceInfo {
    HidDeviceInfo {
        id: id.to_owned(),
        vendor_id: 0x1234,
        product_id,
        interface: 0,
        product: "Pad".to_owned(),
        ..HidDeviceInfo::default()
    }
}

fn map() -> HidMap {
    HidMap::parse(MAP).unwrap()
}

fn eventually(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn lights_are_sent_as_whole_reports_only_when_they_change() {
    let engine = Engine::default();
    let mut feedback = HidFeedback::new(&map());
    let mut sent = Vec::new();
    let mut tick = |engine: &Engine, sent: &mut Vec<Vec<u8>>| {
        feedback.update(engine, 0.0, |r| sent.push(r.to_vec()))
    };
    assert_eq!(tick(&engine, &mut sent), 0, "unknown ids leave lamps alone");
    engine.set("deck.0.play", 1.0);
    engine.set("deck.0.cue", 1.0);
    assert_eq!(tick(&engine, &mut sent), 1);
    assert_eq!(tick(&engine, &mut sent), 0);
    engine.set("deck.0.cue", 0.0);
    tick(&engine, &mut sent);
    assert_eq!(sent, [vec![128, 127, 0b1000, 0], vec![128, 127, 0, 0]]);
}

#[test]
fn an_unnumbered_output_report_is_written_behind_a_zero_id() {
    let json = MAP
        .replace(r#""id": 128, "length": 4"#, r#""id": 0, "length": 2"#)
        .replace(r#""report": 128, "byte": 1"#, r#""report": 0, "byte": 0"#)
        .replace(r#""report": 128, "byte": 2"#, r#""report": 0, "byte": 1"#);
    let engine = Engine::default();
    engine.set("deck.0.play", 1.0);
    let mut sent = Vec::new();
    HidFeedback::new(&HidMap::parse(&json).unwrap())
        .update(&engine, 0.0, |r| sent.push(r.to_vec()));
    assert_eq!(sent, [vec![0, 127, 0]]);
}

#[test]
fn only_mapped_devices_open_and_they_follow_plug_and_unplug() {
    let mock = MockHidBackend::new();
    let engine = Arc::new(Engine::default());
    engine.set("deck.0.play", 1.0);
    let mapper = Arc::new(HidMapper::new(map()).unwrap());
    let mut hub = HidHub::new(Box::new(mock.clone()), vec![mapper.clone()], engine);

    mock.plug(device("keyboard", 0x9999));
    let status = hub.refresh().unwrap();
    assert_eq!((status.opened.len(), mock.opens()), (0, 0));

    mock.plug(device("pad", 1));
    assert_eq!(hub.refresh().unwrap().opened, ["pad"]);
    assert!(hub.refresh().unwrap().opened.is_empty());
    assert_eq!(mock.opens(), 1);

    // Inputs reach the mapper and the lamps reach the device.
    mock.send_input("pad", &[1, 0, 0, 0, 0, 0]);
    mock.send_input("pad", &[1, 0, 0xFF, 0x0F, 0, 0]);
    eventually(|| mapper.value("mixer.crossfader") == 1.0);
    eventually(|| !mock.written("pad").is_empty());
    assert_eq!(mock.written("pad")[0], [128, 127, 0, 0]);

    mock.unplug("pad");
    assert_eq!(hub.refresh().unwrap().closed, ["pad"]);
    assert!(hub.open_ids().is_empty());

    mock.plug(device("pad", 1));
    assert_eq!(hub.refresh().unwrap().opened, ["pad"]);
    // Lamps are re-sent to the replugged device.
    eventually(|| !mock.written("pad").is_empty());
}

#[test]
fn a_replug_between_two_refreshes_reopens_the_device() {
    let mock = MockHidBackend::new();
    let mapper = Arc::new(HidMapper::new(map()).unwrap());
    let mut hub = HidHub::new(
        Box::new(mock.clone()),
        vec![mapper],
        Arc::new(Engine::default()),
    );
    mock.plug(device("pad", 1));
    hub.refresh().unwrap();
    mock.plug(device("pad", 1));
    // The old handle reads an error, so its thread ends and the next refresh reopens.
    eventually(|| {
        hub.refresh().unwrap();
        mock.opens() == 2
    });
}

#[test]
fn a_capture_log_names_changed_bytes_parses_back_and_replays() {
    let mock = MockHidBackend::new();
    let info = device("pad", 1);
    mock.plug(info.clone());
    mock.set_descriptor("pad", &[0x05, 0x0C, 0x09, 0x01]);
    let mut backend = mock.clone();
    let mut handle = backend.open("pad").unwrap();
    let descriptor = handle.report_descriptor().unwrap();

    let mut text = Vec::new();
    let mut writer = CaptureWriter::new(&mut text, &info, &descriptor).unwrap();
    let (marks, notes) = channel();
    marks.send("crossfader to the right".to_owned()).unwrap();
    mock.send_input("pad", &[1, 0, 0, 0, 0, 0]);
    mock.send_input("pad", &[1, 0, 0xFF, 0x0F, 0, 0]);
    let stop = Arc::new(AtomicBool::new(false));
    let (flag, bus) = (Arc::clone(&stop), mock.clone());
    let unplug = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        flag.store(true, Ordering::Release);
        drop(bus);
    });
    let count = run_capture(handle.as_mut(), &mut writer, &notes, &stop).unwrap();
    unplug.join().unwrap();
    assert_eq!(count, 2);

    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("# changed bytes: 2 3"), "{text}");
    let log = CaptureLog::parse(&text).unwrap();
    assert_eq!(log.descriptor, descriptor);
    assert!(
        log.device.starts_with("1234:0001 interface 0"),
        "{}",
        log.device
    );
    assert_eq!(
        log.entries[0],
        CaptureEntry::Mark("crossfader to the right".to_owned())
    );

    // The review step of ADR 0006: the capture replays through the map.
    let mapper = HidMapper::new(map()).unwrap();
    let mut decoder = mapper.decoder();
    for entry in &log.entries {
        if let CaptureEntry::Report { bytes, .. } = entry {
            mapper.handle_report(&mut decoder, bytes);
        }
    }
    assert_eq!(mapper.value("mixer.crossfader"), 1.0);
}

#[test]
fn a_broken_capture_log_names_the_line() {
    assert!(CaptureLog::parse("nope").is_err());
    let error = CaptureLog::parse("# openmixer hid capture v1\nreport x 01\n").unwrap_err();
    assert!(error.to_string().contains("line 2"), "{error}");
}

#[test]
fn changed_bytes_are_tracked_per_report_id_only_when_the_device_numbers_its_reports() {
    let log = |descriptor: &[u8]| {
        let mut text = Vec::new();
        let mut writer = CaptureWriter::new(&mut text, &device("pad", 1), descriptor).unwrap();
        for report in [[1, 0], [2, 0], [1, 5]] {
            writer.report(0, &report).unwrap();
        }
        String::from_utf8(text).unwrap()
    };
    // Unnumbered: byte 0 is data, so each report is compared with the one before it.
    let unnumbered = log(&[0x05, 0x01]);
    assert!(
        unnumbered.contains("report 0 02 00  # changed bytes: 0"),
        "{unnumbered}"
    );
    assert!(
        unnumbered.contains("report 0 01 05  # changed bytes: 0 1"),
        "{unnumbered}"
    );
    // Numbered (Report ID item 0x85): report 1 is compared with the last report 1.
    let numbered = log(&[0x05, 0x01, 0x85, 0x01]);
    assert!(numbered.contains("report 0 02 00\n"), "{numbered}");
    assert!(
        numbered.contains("report 0 01 05  # changed bytes: 1"),
        "{numbered}"
    );
}

#[test]
fn unplugging_releases_a_held_button() {
    let mock = MockHidBackend::new();
    let mapper = Arc::new(HidMapper::new(map()).unwrap());
    let mut hub = HidHub::new(
        Box::new(mock.clone()),
        vec![mapper.clone()],
        Arc::new(Engine::default()),
    );
    mock.plug(device("pad", 1));
    hub.refresh().unwrap();
    mock.send_input("pad", &[1, 0b10, 0, 0, 0, 0]);
    eventually(|| mapper.value("deck.0.cue") == 1.0);
    mock.unplug("pad");
    hub.refresh().unwrap();
    assert_eq!(mapper.value("deck.0.cue"), 0.0);
}
