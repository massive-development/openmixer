//! `midi` and `hid` share only the `mapping` layer and the crate helpers, and give the same value
//! for the same mode.

use om_controllers::hid::{HidMap, HidMapper};
use om_controllers::midi::{note_on, MidiMapper};
use std::fs;
use std::path::Path;

fn sources(module: &str) -> String {
    read_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(module),
    )
}

fn read_tree(path: &Path) -> String {
    if path.is_file() {
        return fs::read_to_string(path).unwrap();
    }
    fs::read_dir(path)
        .unwrap()
        .map(|entry| read_tree(&entry.unwrap().path()))
        .collect()
}

#[test]
fn neither_protocol_module_reaches_into_the_other() {
    assert!(!sources("midi").contains("crate::hid"));
    assert!(!sources("hid").contains("crate::midi"));
    let shared = sources("mapping");
    assert!(!shared.contains("crate::midi::") && !shared.contains("crate::hid::"));
}

#[test]
fn a_toggle_gives_the_same_values_from_a_midi_note_and_a_hid_button() {
    let midi = MidiMapper::new();
    midi.load_from_json(
        r#"{"mappings":[{"type":"note","number":1,"target":"t","mode":"toggle","min":2,"max":5}]}"#,
    )
    .unwrap();
    let hid = HidMapper::new(
        HidMap::parse(
            r#"{"version":1,"device":{"vendorId":1,"productId":1},
                "inputs":[{"length":1,"controls":[{"name":"b","type":"button","byte":0}]}],
                "mappings":[{"control":"b","target":"t","mode":"toggle","min":2,"max":5}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut decoder = hid.decoder();
    for _ in 0..3 {
        midi.handle_message(&note_on(1, 1, 127));
        hid.handle_report(&mut decoder, &[1]);
        hid.handle_report(&mut decoder, &[0]);
        assert_eq!(midi.value("t"), hid.value("t"));
    }
}
