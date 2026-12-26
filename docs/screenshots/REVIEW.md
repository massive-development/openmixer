# Screenshots

Every PNG here is the Tauri window (the only window), captured on 2026-12-25 at its default 1600x960: debug build without the `onnx` feature, Xvfb with software GL, no window manager, `--mock-device`, generated demo tracks. No real display, sound card or real music was used.

## Files

| File | Theme | App flags, then what was pressed |
|---|---|---|
| `main-dark`, `main-daylight`, `main-harbour` | named | `--demo-library` |
| `cues-loop-dark`, `cues-loop-daylight` | named | `--demo-scene=cues` |
| `meters-lit-dark`, `meters-lit-daylight` | named | `--demo-scene=meters` |
| `sampler-open-dark`, `sampler-open-daylight` | named | `--demo-scene=sampler` |
| `main-fx` | dark | `--demo-scene=fx` |
| `main-stems` | dark | `--demo-scene=stems --mock-stems`, wait for the separation (about 75 s), Load stems |
| `main-record` | dark | `--demo-scene=cues`, Record |
| `main-automix` | dark | `--demo-library`, Play on deck A, Automix On |
| `settings-<page>` | dark | `--demo-library --settings=<page>` (`midi` and `mapping` add `--demo-map`) |

There is no platter capture: the window draws no platter (#428).

## Recapturing

Run each row with `--mock-device`, its flags and `--ui-drive-out=<file>` (the file appears once the layout has settled), then grab the display with `import -silent -window root <png>`. The theme is the `theme` key of the preferences file named by `OPENMIXER_PREFS`, for example `{"version":11,"theme":"openmixer.daylight"}`. Wait a few seconds for track analysis, or the decks show `--` for BPM.

Set `HOME` and `TMPDIR` to neutral temporary folders: the Library, Recording, Plugins, Stems, MIDI and Mapping pages print paths, so a user name would end up in the picture.

## Known visual issues

Checked by eye on these captures, and against the code where a value is quoted.

- Some settings pages draw checkboxes and sliders in the native blue (#425).
- The Stems tab's status line is cut before the stems are loaded (#426).
- Open design decisions (#427): red meter zone from -3 dB, 13 px deck title, deck B's accent for selection, faint daylight control edges, no selected-deck outline or splash loader, "No tracks match" for an empty library, no bar or beat counter in the deck head.

The demo tracks are synthetic, so waveform shapes and colours are not representative (#139). Not checked here: a live display (#136, #137, #158), other window sizes and densities, and long track names in the Automix bar.
