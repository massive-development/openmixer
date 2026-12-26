# OpenMixer Test Data

Repo-root `fixtures/` holds the small test inputs that Rust tests (and, for `ui-bridge/`, the web front end's TypeScript tests) read.

## Rules
- Only test data, no copyrighted content
- All fixtures must be permissively licensed (CC0, MIT, or similar)
- Keep each file small; generate larger audio in tests instead of checking it in

## Contents
- `controllers/test_map.json`, `controllers/test_trace.json` - controller map and MIDI trace fixtures for the `om-controllers` MIDI tests
- `import/itunes_small.xml`, `import/rekordbox_small.xml`, `import/traktor_small.nml`, `import/virtualdj_small.xml` - small hand-written library exports (original content, not copies of any real export), used by the library import tests (the Serato and Engine DJ tests generate their files in `crates/om-library/tests/serato_import.rs` and `engine_import.rs`)
- `controllers/generic_mixer_trace.json`, `controllers/generic_pads_trace.json` - MIDI traces replayed against the generic maps in `resources/controllers/` (`om-controllers/tests/controller_maps.rs`)
- `controllers/generic_mixer_sim_trace.json` - a version 2 trace (device "Generic 4 Channel Mixer") replayed through the mock backend by the `om-controllers` and `openmixer` simulation tests. Record your own with `--midi-capture` and play it with `--midi-sim` ([mapping editor](../docs/features/mapping-editor.md#recording-and-simulating-midi-hardware))
- `controllers/hid/test_map.json` - synthetic HID report map (no real device) for the `om-controllers` and `openmixer` HID tests
- `artwork/demo-cover-a.png`, `artwork/demo-cover-b.png` - original abstract demo covers (CC0), embedded by the demo library so the Tauri window shows cover art without a user file
- `controllers/record_map.json`, `controllers/sampler_map.json`, `controllers/stem_map.json` - example maps for the recorder, sampler and stem targets
- `ui-bridge/snapshot-v3.bin` - the golden snapshot packet (version 3, no v2 compatibility): `om-ui-bridge` asserts its packer writes it, and `crates/om-ui-tauri/web/src/lib/packet.test.ts`, `clock.test.ts` and `deck/deckHeader.test.ts` decode it. Rewrite with `cargo test -p om-ui-bridge write_golden -- --ignored` after a layout change
- `ui-bridge/meter-table.txt` - meter level to bar fraction and zone, checked against `om_ui::meter::MeterScale` (`crates/om-ui-bridge/tests/meter_table.rs`) and by the web front end (`src/lib/meter.test.ts`)
- `crates/om-stems/tests/fixtures/htdemucs_reference.json` (outside this folder) - what Demucs produces for a deterministic segment, written by `tools/htdemucs_reference.py`

Controller captures for named devices belong here too, with a provenance note in `docs/controllers/` (ADR 0006).
