# Mapping editor (Todo 36, logic and view level)

> The `om-ui-gpui` code named below was removed on 2026-11-21 (last commit with it: `117ea60`; `git show 117ea60:<path>`). The `om-ui` models and `openmixer` services stay; the Tauri Mapping page is described below.

- `om-controllers/src/midi/editor.rs` (`MapEditor`): the edit model over `MidiMapper`. Add, delete, duplicate, undo and redo, conflicts and resolution, learn (`learn_into`, `learn_new`, `poll_learn`; the page's `learn_selected` calls `learn_into`), save with a `.bak`, import, export, reset to the default map, and the unsaved guard. Edits reach the running mapper at once.
- `om-ui/src/mapping_editor.rs` (`MappingEditorPage`): the view-model over `MapEditor`: filter, rows, the binding form, the monitor lines, status text. `tick()` completes a learn; it is called from the UI pump.
- `om-ui-tauri/web/src/lib/settings/MappingPage.svelte` and `openmixer/src/gui_tauri_devices.rs`: the Mapping page of the Tauri window. The page polls `mapping_page` twice a second, which runs `tick()`; a learn that finishes while the page is closed binds at once on the mapper, and its undo step and selection are recorded the next time the page polls or an edit is made (the GPUI tab ticked every frame). The editor lives as long as the window, so its undo history survives closing the overlay.
- MIDI learn targets: `om-ui/src/settings/learn_targets.rs` lists every control the router takes and the group each is filed under (left out: `sync.<d>.sync`, the same switch as `deck.<d>.sync`, and the per-unit FX tempo). `LearnRequest::for_target` (`om-controllers`) gives each its range and button or toggle behaviour, with engine limits and FX parameter ranges read from `om-engine`. Both Settings pages show the list through `web/src/lib/settings/TargetPicker.svelte`.
- Centre of travel: a binding's optional `center` is the value at 12 o'clock (7-bit 63 or 64), linear on each side of it, in MIDI and HID maps. Without it, a filter, EQ, trim, master or cue level binding that spans the control's own range uses the detent the on-screen knob has (0 dB, unity, filter off), so maps saved before the field existed are neutral at 12 o'clock too; any other binding is linear. Name the midpoint of the range as `center` to make such a binding linear. The form does not show the field; an edit keeps it while the range holds it.
- `openmixer/src/composition.rs`: `AppComposition::mapping_editor()` builds the page over the attached MIDI service (`None` until `attach_midi`).
- Demo: `--demo-map` merges the fixture maps into `<scratch>/map/demo-map.json` on the mock controller.

## Recording and simulating MIDI hardware

Record a controller once, then work on its map and run tests without it.

```bash
cargo run -p openmixer -- --midi-list
cargo run -p openmixer -- --midi-capture=MIXER --midi-capture-out=fixtures/controllers/my_mixer_trace.json
cargo run -p openmixer -- --mock-device --midi-sim=fixtures/controllers/my_mixer_trace.json
```

- `--midi-list` prints each input's id and name.
- `--midi-capture=MATCH` opens one input: the id equal to `MATCH`, else the only name containing it (case ignored). `MATCH` may be left out when there is one input. Operate the controls, then press Enter (or end standard input) to stop and save. Ctrl-C discards the capture. Without `--midi-capture-out=PATH` the trace goes to standard output; a capture with no messages writes nothing. SysEx, clock and active sensing are not recorded.
- `--midi-sim=PATH` (window only) replaces the system MIDI backend with a mock input named after the trace's device, so no MIDI hardware is opened. The input stays open whatever the MIDI preferences select, and the trace plays once, starting 2 s after launch. `--mock-device` keeps the audio silent; it is a separate flag.

A trace is JSON: `version` (2; a file without it is version 1), `name`, `device` (the recorded input's name) and `events`, each `{"time": seconds from the start, "bytes": "B0 07 64"}`.

The simulation does not pick a map. It uses the one the app loads at start (Settings > MIDI, or the demo map with `--demo-map`), so choose yours before a run. A map's `device` field is the hint to match against the recorded device name (`om_controllers::midi::select_map`).

Commit traces as `fixtures/controllers/*_trace.json`; tests replay them headlessly with `om_controllers::midi::replay_trace_to_mock`.
