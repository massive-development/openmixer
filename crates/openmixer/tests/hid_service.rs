//! The app's HID wiring over the mock backend: maps from a folder, hot-plug, input to the router,
//! and the capture flags.

use om_controllers::hid::{HidDeviceInfo, MockHidBackend};
use om_core::{ParameterTarget, StateReader};
use openmixer::hid_service::{load_maps, HidService};
use openmixer::hid_tool::{command, list, pick, HidCommand};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAP: &str = include_str!("../../../fixtures/controllers/hid/test_map.json");

#[derive(Default)]
struct Seen(Mutex<Vec<String>>);

impl ParameterTarget for Seen {
    fn set_parameter(&self, id: &str, _value: f64) -> bool {
        self.0.lock().unwrap().push(id.to_owned());
        true
    }
}

struct NoState;

impl StateReader for NoState {
    fn read_state(&self, _id: &str) -> Option<f64> {
        None
    }
}

fn pad() -> HidDeviceInfo {
    HidDeviceInfo {
        id: "pad".to_owned(),
        vendor_id: 0x1234,
        product_id: 1,
        interface: 0,
        product: "Pad".to_owned(),
        ..HidDeviceInfo::default()
    }
}

#[test]
fn maps_load_from_a_folder_and_a_bad_one_is_named() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load_maps(&dir.path().join("missing")).0.len(), 0);
    std::fs::write(dir.path().join("a.json"), MAP).unwrap();
    std::fs::write(dir.path().join("b.json"), "{}").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
    let (maps, errors) = load_maps(dir.path());
    assert_eq!(maps.len(), 1);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("b.json"), "{errors:?}");
}

#[test]
fn a_mapped_device_drives_the_router_target() {
    let mock = MockHidBackend::new();
    mock.plug(pad());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.json"), MAP).unwrap();
    let seen = Arc::new(Seen::default());
    let service = HidService::start(
        Box::new(mock.clone()),
        load_maps(dir.path()).0,
        Arc::new(NoState),
        seen.clone(),
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while mock.opens() == 0 {
        assert!(Instant::now() < end, "never opened");
        std::thread::sleep(Duration::from_millis(2));
    }
    mock.send_input("pad", &[1, 1, 0, 0, 0, 0]);
    while seen.0.lock().unwrap().is_empty() {
        assert!(Instant::now() < end, "no input");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(seen.0.lock().unwrap()[0], "deck.0.play");
    drop(service);
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| (*a).to_owned()).collect()
}

#[test]
fn capture_flags_parse_hex_ids() {
    assert_eq!(command(&args(&["--mock-device"])), Ok(None));
    assert_eq!(command(&args(&["--hid-list"])), Ok(Some(HidCommand::List)));
    let wanted = HidCommand::Capture {
        vendor_id: 0x17cc,
        product_id: 0x001f,
        interface: Some(3),
        out: Some("s.log".to_owned()),
    };
    assert_eq!(
        command(&args(&[
            "--hid-capture=17cc:001f:3",
            "--hid-capture-out=s.log"
        ])),
        Ok(Some(wanted))
    );
    assert!(command(&args(&["--hid-capture=17cc"])).is_err());
    assert!(command(&args(&["--hid-capture=zz:1"])).is_err());
}

#[test]
fn list_and_pick_use_the_backend() {
    let mut mock = MockHidBackend::new();
    mock.plug(pad());
    let mut out = Vec::new();
    list(&mut mock, &mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "1234:0001:0  usagepage 0000  Pad\n"
    );
    assert_eq!(pick(&mut mock, 0x1234, 1, None).unwrap().id, "pad");
    assert!(pick(&mut mock, 0x1234, 1, Some(2)).is_err());
}
