# Web front end: the Tauri window (ADR 0009)

## What it is

The app's window: the decks screen (waveforms, deck headers, transport, hot cues, loops, mixer and meters), built with Tauri v2 and a Svelte 5 front end, running on the real engine. [ADR 0009](../adr/0009-web-front-end-tauri-trial.md) makes the web front end the interface; the GPUI window was removed on 2026-11-21, so this is the only window. (The file keeps its name from the trial.)

- Behind the `gui-tauri` cargo feature of `openmixer`, on by default. `--no-default-features` builds the headless binary. The old `--ui=tauri` flag is still accepted and does nothing.
- Opens the stored output device (else the default output); a device that does not open falls back to the silent mock with a no-device notice. `--mock-device`, `--smoke`, `--ui-bench`, `--ui-drive-out` and the demo flags always run on the mock, so tests and tooling never reach a sound card. The **Settings** button in the top bar opens the settings overlay (Audio, Appearance, Library, Sync, Automix, Recording, Broadcast, Turntables, Video, Connector, Discord, Lighting, Timecode, Laser, DMX, OSC, Link, MIDI, Mapping, Plugins and Stems; see [Settings](#settings)); its Audio page changes the audio system, output device, sample rate, buffer size, master output and headphone cue pair. The Library page manages watch folders, scans and DJ-library imports.
- Loads tracks: each deck header's **Load** button opens the system file dialog, and a file dropped from the desktop lands on the deck under the pointer (header, panel or waveform lane; elsewhere, the half of the window it is in). See [Loading tracks](#loading-tracks).
- The installers (`tools/package.sh`, [Installers](#installers)) build this window as the app.

## Build and run

Linux packages: `libwebkit2gtk-4.1-dev` on top of the usual ones (see [build.md](../guidelines/build.md#tauri-window-web-front-end)). Node: 22 (22.12 or newer), 24, or 26 and later (Vite 8 and Vitest 5 refuse older; Vitest also refuses 23 and 25). CI uses Node 22.

```bash
cd crates/om-ui-tauri/web && npm ci && npm run build && cd -    # writes web/dist
cargo run -p openmixer -- --mock-device
cargo run -p openmixer -- --mock-device --demo-library
cargo run -p openmixer -- --mock-device --demo-scene=cues
cargo run -p openmixer -- --mock-device --smoke
```

- `npm run build` first runs `npm run fonts`, which copies `resources/fonts/` into `web/public/fonts/` (ignored by git), then `vite build` into `web/dist/` (ignored by git).
- The front end is embedded at compile time (`tauri::generate_context!`), so rebuild `web/dist` before the cargo build that should show a front-end change. Without `web/dist`, `build.rs` writes a placeholder `index.html` so the crate compiles; the window is then blank and `--smoke` fails.
- Demo flags it honours: `--demo-library` (two generated tracks into decks A and B, from a library in the scratch folder `openmixer-smoke-<pid>` under the temp dir) and `--demo-scene=NAME` (staged on deck A; implies the demo library). Without either, a plain run opens the user's library (as the GPUI window did) with empty decks; `--smoke`, `--ui-bench` and `--ui-drive-out` runs open no library. `--demo-map` attaches the mock controller and loads the demo map into the scratch folder; `--demo-automix` and `--demo-record` are in `DEMO_FLAGS` but stage nothing in this window. `--demo-lighting` streams lighting to a loopback stand-in strip ([lighting](lighting.md#demo)). The scratch folder is removed when the window closes, unless it holds a bench report.
- Theme: the saved theme, or `OPENMIXER_THEME=<theme id>` for the session (`openmixer.dark`, `openmixer.daylight`, `openmixer.harbour`). An `Automatic` density follows the window: the front end reports its size at start and after a resize (`window_resized`), and `main_layout::resolve_density` picks Roomy or Compact from it. The window opens at 1600 × 960 and cannot go below 1280 × 720 (`tauri.conf.json`). The theme is sent at start, on a density change and by each Appearance edit (live switch).
- On Linux the app sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` unless it is already set (`om_ui_tauri::prepare_environment`, called first in `gui_tauri::main`). Under WSL run it with `WAYLAND_DISPLAY=` as other windows.

## The two crates

| Crate | Owns | Depends on |
|---|---|---|
| `om-ui-bridge` | Toolkit-free conversions, tested headless, no `unsafe`: the snapshot packet (`pack_snapshot`, `packet_len`), packed waveform peaks (`pack_peaks`, `pack_partial_peaks`, `peak_levels`), the slice's control keys and ids (`slice_control_ids`) and their specs from the `om-ui` widget models (`slice_controls`), a knob's printed value (`caption_text`), validated dispatch (`dispatch_control`), and theme tokens as CSS (`theme_css`). Errors: `BridgeError`. | `om-core`, `om-analysis`, `om-ui` |
| `om-ui-tauri` | The Tauri v2 window: the commands, the `deck-changed` and `artwork-changed` events, the stream thread, the control thread that pumps the demo library, track loader and artwork worker, strip ink, the bench report, the `--ui-drive-out` layout map and state file, the smoke watchdog, OS media keys and now-playing, and OS notifications when a recording stops or the stem queue empties. The Svelte front end is in `web/`, the icons in `icons/`. No `unsafe`. Errors: `ShellError`, `BenchError`, `DriveError`. | `om-ui-bridge`, `om-engine`, `om-ui`, `om-analysis`, `om-core`, `tauri` 2, `tauri-plugin-dialog` 2.8 (file dialogs), `souvlaki` 0.9.3 (OS media controls), `notify-rust` 4.19 (desktop notifications), `zbus` 5 (Linux media-session probe) |

The composition (engine, router, theme, demo library) comes from the binary: `crates/openmixer/src/gui_tauri.rs`, using the start-up steps in `openmixer::startup` (mock output, starting the output, demo tracks and decks), and `openmixer::wiring` for the stems host, the automix runner and saved preferences. `main.rs` dispatches to it unless `--headless` is given.

## Data flow

### Snapshot stream (out)

`start_stream` starts the thread `om-ui-stream`, which every 1/30 s pulls `DjEngine::snapshot()`, packs it with `pack_snapshot` into one reused buffer and sends the bytes through a Tauri `Channel`. A deadline pacer advances by one period per packet and resets when it falls behind, so a late tick never becomes a burst. The front end decodes each packet (`web/src/lib/packet.ts`), drops bytes that do not decode, and interpolates the playhead between packets (`clock.ts`: position + elapsed × file rate × effective rate, wrapped inside an active loop, clamped to the track). BPM and remaining-time estimates use the effective rate; the tempo fader shows `rate`.

Packet layout (version 6, little-endian; `packet_len(2, 2)` is 256 bytes). Offsets are from the start of each block.

| Block | Offset | Size | Type | Field |
|---|---|---|---|---|
| Header (24) | 0 | 4 | u32 | magic `0x4F4D5331` |
| | 4 | 2 | u16 | version, `6` |
| | 6 | 1 | u8 | deck count (saturates at 255) |
| | 7 | 1 | u8 | channel count (saturates at 255) |
| | 8 | 8 | u64 | `EngineSnapshot::ticks` |
| | 16 | 4 | f32 | `age_ms`: milliseconds `DjEngine::snapshot()` took on the stream thread |
| | 20 | 4 | u32 | reserved, 0 |
| Deck (64 each, at 24 + 64 × i) | 0 | 8 | i64 | position, source frames |
| | 8 | 8 | i64 | length, source frames |
| | 16 | 8 | f64 | `rate`: the user's tempo fader |
| | 24 | 8 | f64 | file sample rate |
| | 32 | 1 | u8 | flags: bit 0 loaded, 1 playing, 2 looping, 3 sync, 4 keylock; bits 5-6 sync state (0 off, 1 armed, 2 tempo-matched, 3 locked) |
| | 33 | 1 | u8 | modes: bit 0 slip, 1 snap to beat, 2 reverse, 3 tempo leader |
| | 34 | 6 | | padding, 0 |
| | 40 | 8 | i64 | loop start, source frames |
| | 48 | 8 | i64 | loop end, source frames |
| | 56 | 8 | f64 | `effective_rate`: fader × temporary sync correction × held nudge |
| Channel (40 each, after the decks) | 0 | 4 × 10 | f32 | peak left, peak right, fader, trim, filter, EQ low, EQ mid, EQ high, headphone cue (0 or 1), crossfader side (0 thru, 1 left, 2 right) |
| Master (24, last) | 0 | 4 × 6 | f32 | peak left, peak right, master gain, crossfader, cue level, cue mix |

A wrong magic, a wrong version or a buffer shorter than the counts say is refused. The golden packet `fixtures/ui-bridge/snapshot-v6.bin` is asserted by the Rust tests and decoded by the TypeScript tests; `cargo test -p om-ui-bridge write_golden -- --ignored` rewrites it. Version 6 (which added the transport modes) replaces version 5 with no backward compatibility: older versions are refused, the shell and web front end ship together, and any layout change bumps `PACKET_VERSION` on both sides and regenerates the golden fixture.

### Controls (in)

1. At start the front end calls `controls` once. It returns a map from front-end key to spec: `id` (canonical `ParamId` string), `min`, `max`, `default`, `detent` (or null), `kind` (`toggle`, `trigger`, `continuous` or `choice`), `label` (the word GPUI printed, or empty), `law`, `ticks`, `snap`, `readout`, `options`. `om_ui_bridge::slice_controls` reads every range, default, detent and label off the `om-ui` widget models the GPUI window built (`ChannelStrip`, `MasterSection`, `CrossfaderSection`, `TransportButton`, the loop sizes); tempo is the pitch fader's narrowest range (0.92 to 1.08, default 1.0) and seek is 0 to 1 of the track. The other four come from the definitions GPUI applied (`om_ui::fader_law`, `om_ui::control::snap_with_bypass`, `om_ui::control::Readout`):

   | Field | Shape | Carried by |
   |---|---|---|
   | `law` | `{ "kind": "linear" }`, or `{ "kind": "knots", "knots": [[position, value], ...] }` with positions rising from 0 to 1 | Knots: the channel faders (`FaderLaw::Channel`) and the master (`FaderLaw::Master`), sampled at every 1% of travel; the laws are linear in dB between their own knots, so interpolating the samples stays within 0.01 dB of them. Linear: every other control, where a detent strictly inside the range still takes the middle of the travel. |
   | `ticks` | `[{ "pos", "label", "major", "unity" }]`, loudest first | The channel faders and the master: every dB mark of `om_ui::fader_law::marks`, the label only where GPUI printed one (the major marks). Empty for every other control. GPUI also dropped marks closer than 12 px on a short fader; the front end does not. |
   | `snap` | `{ "at", "width" }` or null | Trim, filter and EQ: the knob's detent and 3% of its range (`Knob::detent_width`). Null elsewhere, the master included (GPUI dragged it as a fader, which never pulls). |
   | `readout` | `"gain"`, `"decibels"`, `"filter"`, `"percent"`, `"whole"`, `"fixed2"` or null | The knobs: the name of the `om_ui::control::Readout` of the knob model (`Knob::readout`; trim and master `gain`, EQ `decibels`, filter `filter`; an FX mix `percent`, an FX parameter `whole` or `fixed2`), from `om_ui_bridge::readout_name`. Null for every control that is no knob. |

   The front end maps travel through `law` both ways (`lib/controls/range.ts`), so a drag, an arrow key (1% of travel, 10% with Shift or a page key) and the thumb's place for a snapshot value all follow the same taper; the master knob turns through the master taper too, and its detent mark sits at unity's angle on it. `fixtures/ui-bridge/fader-law.txt` holds the knots and 18 travel positions with their gains; `om-ui-bridge`'s `tests/fader_law_table.rs` checks it against the specs and `FaderLaw`, and `range.test.ts` against its interpolation (`cargo test -p om-ui-bridge --test fader_law_table write_table -- --ignored` rewrites it).
   A knob prints its value under its label, as GPUI's mixer did: `om_ui_bridge::caption_text`, the readout's `Readout::text` without the unit the label names (GPUI's `caption_value` in `mixer_view.rs`): `0`, `+6`, `-inf`, `KILL`, `Off`, `LPF 50%`. The front end ports the six readouts its knobs use (`lib/controls/readout.ts`, `captionText`; the knob's `aria-valuetext` is `spokenText`, the same reading with its unit and sign in words); `fixtures/ui-bridge/knob-text.txt` holds 51 (key, readout, value, text) rows that `tests/knob_text_table.rs` regenerates from `caption_text` and `readout.test.ts` checks against the port (`cargo test -p om-ui-bridge --test knob_text_table write_table -- --ignored` rewrites it). The value sits under the label in the mono face at the label size, `--om-text-secondary`; the master's sits under the master heading. While dragged it shows the local value. The label alone sets the knob column's width: the filter's `LPF 5%` to `HPF 100%` (33 to 44 px at 11 px) are wider than `FILTER` (32 px) and run out into the gap towards the fader, on the side away from the knob.
2. Keys: per deck `deck<d>.play`, `.cue`, `.sync`, `.tempo`, `.seek`, `.hotcue<0..7>`, `.hotcue<k>.clear`, `.loop.<beats>` (0.25, 0.5, 1, 2, 4, 8, 16, 32) and `.loop.exit`; per channel `ch<c>.fader`, `.trim`, `.filter`, `.eq.low`, `.eq.mid`, `.eq.high`, `.pfl` (headphone cue), `.xfader` (crossfader side); and `mixer.crossfader`, `mixer.master`, `mixer.cue.level`, `mixer.cue.mix`. For example `deck1.tempo` is `deck.1.rate` and `deck1.loop.0.25` is `deck.1.loop.quantized.0.25`. `deck<d>.cue` is a trigger: stopped it sets the main cue at the playhead, playing it jumps to the main cue (or the start when unset) and pauses; the label is `TransportButton::Cue`'s.
3. A control writes with `control(key, value)` in `ipc.ts`: an unknown key is refused in the front end without calling the shell; otherwise the `control` command receives the spec's id and the value. Toggles send the opposite of the state the snapshot reports, triggers send 1, continuous controls send engine units, and a `choice` (the crossfader side) sends the value of the option pressed; the options, their words and their tooltips come in the spec's `options`.
4. `dispatch_control` rejects a non-finite value, parses the id with `ParamId::from_str`, validates it, and dispatches it once through the `ParameterRouter`; any failure returns an error string and dispatches nothing. It runs in the `control` command, which Tauri runs on the main thread, never on the audio thread. The command accepts any valid id, not only the slice's.

### Deck data

- `deck_info(deck)` returns the track (`title`, `artist`, `bpm`, `key`), `trackId` (the library row loaded in the deck, null when empty or not from a library), the header words GPUI's `TrackHeader` printed (`titleText`, `keyText`), `firstBeatFrame` (the beat grid's beat 0), `beatsPerBar` (the grid's meter, default 4), `gridConfidence` (0..1 confidence of an analysed grid, null for a stored or corrected grid), `gridLowConfidence` (true below 0.5, shown as a **Check** mark), `sampleRate`, `numSamples`, `spectral`, the peak level table `levels` (`samplesPerPoint`, `len` per level), `hotcues` (eight frames or null), `mainCue` (the main cue frame or null), `hotcueMeta` (per slot `{ colour, label }`: the stored `#rrggbb` colour or null when it has no visible colour, and the sanitised label with control, bidi and zero-width format characters removed, whitespace collapsed, and length capped), `sections` (`label`, `startFrame`, `endFrame`; the cached structure aligned with `om_analysis::arrange`, kept as analysed without a grid, empty without a structure or a usable sample rate, with out-of-range frame casts skipped), `zoom` (`levels` of `seconds` and `label`, `defaultStep`, and `source`: `phrase`, `bar` or `seconds`), `generation` (counts every change: track, waveform, hot and main cues, stored cue label or colour, structure, grid, phrase, waveform progress), `peaksGeneration` (counts waveform changes only: a new `WaveformData` prefix or completion, or going to or from none) and `waveformProgress` (`{ state, coverage, version, attempt, revision }`: `none`, `pending`, `partial` while a deck's watched analysis publishes prefixes, `complete`, or `failed`; `coverage` is the shown share 0..1, `version` the snapshot contract checked by the front end, and `attempt`/`revision` order snapshots so stale ones lose). `hotcues` comes from the engine and `hotcueMeta` from the control thread's last publish, so a cue changed on the engine can pair with the previous metadata for one 30 Hz tick; an empty pad never shows or speaks stored metadata. A beat grid's BPM takes precedence over the track's, as in GPUI. Grid corrections live on each deck's **Grid** tab and are Rust-provided controls (`deck.<d>.grid.x2`, `grid.half`, `grid.downbeat`, `grid.nudge.back`, `grid.nudge.forward`, `grid.meter`) with ranges and meter choices from `om-ui-bridge`; edits swap an immutable engine grid and the control thread pumps them back into the track's stored library grid. The waveform shader and bar numbers use `beatsPerBar` (uniform `u_beatsPerBar`).
- `artwork(trackId)` returns raw bytes (`ArrayBuffer`): generation (u64 LE), kind (u8: 0 none, 1 PNG, 2 JPEG), width and height (u32 LE), then the image bytes. Generation 0 means the cover is not loaded yet and the command queued a request for the control thread; later answers carry the stored generation. `artwork-changed` (payload `{ trackId, generation }`) is emitted when the worker finishes a track, including a track with no usable cover. The worker is `om_ui::artwork_binding::ArtworkLoader` (thread `om-ui-artwork`, read-only library connection and its own 16-track LRU cache); `om_ui_tauri::ArtworkStore` keeps the latest 64 views, deduplicates requests, bounds the waiting request queue to the 64 newest tracks (so fast scrolling drops stale reads instead of queueing them) and hands results to the control thread and commands, so neither the UI nor the audio thread reads the library for art. A rescan that changes or removes a track's cover drops the cached copy, and it is read again. The deck headers and the library's Art column share the front end's `ArtworkCache` (`lib/artwork.ts`, `lib/artworkCache.svelte.ts`): object URLs are created once per track and revoked when no component shows the cover. A missing cover shows the token-coloured placeholder tile; a loaded image's alt text is `Cover art for <title>`.
- `deck_peaks(deck)` returns raw bytes (an `ArrayBuffer`): first the deck's `peaksGeneration` as a little-endian u64 (8 bytes, read together with the peaks so a late answer is recognised), then every level of the track's `WaveformData`, finest first, back to back, four bytes per point: body, low, mid, high. Each byte is the height (0 to 1 of the half-height, before `FILL`) the GPUI Low-Band strip drew for that point, normalised by the track's reference, times 255. With `spectral` false the whole height is in the low byte and the lane is a colourless silhouette. No peak bytes (only the 8-byte generation) while the deck has no waveform. For a `partial` deck the levels are a prefix of the waveform and are packed with the fixed `PENDING_REFERENCE` so the already-drawn points keep identical heights as more audio arrives; completion packs with the full track's reference. The front end's `PeakSync` keeps at most one fetch in flight and coalesces newer partial generations to the latest desired one, so stale answers cannot replace a newer prefix.
- `deck-changed` (payload `{ deck, generation }`) is emitted from the control thread when a deck's track, waveform, hot or main cues, stored cue label/colour, structure, grid or phrase change; the generation counts the changes. Cached structures compare equal content (the loader keeps one `Arc` while the analysis is unchanged), so a prep refresh that reads the same structure does not move the generation; a grid or phrase correction does. Installing the demo library's track loader measures every deck under the same lock and emits the changes at once, so `deck_peaks` read before the first tick already carries the generation of the waveform it returns. The deck headers, panels, lanes and overview reload `deck_info` on every event, so cue flags, the main cue marker, cue ticks, titles, section hints and zoom levels follow at once. The lanes and the overview call `deck_peaks` (and the lanes upload a texture, the overview redraws its canvas) only when `peaksGeneration` differs from the one they last showed; a hot cue, title, structure or grid change fetches no peaks. An answer whose generation is not the newest the deck info named is dropped, so a late answer never replaces newer peaks (`lib/peaks.ts`, `PeakSync`).

### Strip ink and waveform style

`strip_ink(deck)` returns one deck's Low-Band lane colours and marker sizes, built per deck before the window opens by `om_ui_tauri::strip_ink_dto_for` from the same `om_ui::waveform::StripInk` the GPUI strip used: `well`, `body`, `highs` (`#rrggbb`) and `highsAlpha`, `playedShade` and `playedShadeAlpha` (overview only; null when the style dims the played part instead), grid bar and beat colours with alphas, `playhead`, `playheadHalo`, their widths, `cueGuide` and its alpha, `mainCue`, the eight hot cue colours, `textPrimary` and `onAccent` (theme tokens cue flags pick readable text from against a stored cue colour), structure section ink (`sectionFill`, `sectionFillAlpha`, `sectionEdge`, `sectionEdgeAlpha`, `sectionLabel`, `sectionLabelBg`, `sectionLabelSize`, `sectionLabelGap`, `sectionLabelMinWidthPx`), and the bar number and cue flag sizes; `barNumberInset` and `sectionLabelGap` come from the active density's space-2 and space-1 tokens and the strip's CSS uses those same DTO values, so placement, CSS and compact/roomy spacing agree. `waveform_style` returns the GPUI strip's `fill`, `playedBrightness` and `minHalfPx` plus the fallback fixed-seconds zoom plan (`4`, `8`, `16`, `32` s; default `8` s; source `seconds`), pinned by `fixtures/ui-bridge/waveform-fallback.json` to the front end's local fallback. If `waveform_style` fails, the lanes fall back locally to that same fixed-seconds plan, so drawing and seek keys keep working. The shader and the overlays carry no colour of their own.

### Theme CSS

`theme_css` returns one `:root { ... }` block that the front end puts in a `<style id="om-theme">` before its first paint. Naming and units are in [styling.md](../styling.md#the-web-front-end-tauri-window).

## Threads

| Thread | Name | Runs | Stops |
|---|---|---|---|
| Main | (Tauri event loop) | the window and the synchronous commands (window setup, control writes, hardware controls, settings pages and edits, sampler/stem/header actions, MIDI/Mapping/Plugins pages) | when the window closes or the app exits |
| Tauri async runtime | (Tauri's) | `start_stream`, `deck_peaks`, `deck_info`, `artwork`, the `library_*` commands, `library_prefs_change`, `library_sources`, `library_sources_change`, `automix_playlists` and the stem download/cache actions; commands that reach the control thread wait up to 5 s for its answer | with the app |
| Artwork | `om-ui-artwork` | reads covers from the library file read-only for the control thread's `ArtworkLoader` (its own 16-track LRU cache) | when the channels close with the app |
| Stream | `om-ui-stream` | packs and sends snapshot packets at 30 Hz | when `start_stream` replaces it, when the sink fails (the webview is gone), or when `run` closes the stream slot after the window closes; it is joined |
| Control | `om-ui-control` | builds the library hub (services, track loader and the browser's `LibraryPanel`; none can move between threads), then at 30 Hz runs the library calls the commands queued, the queued loads (emitting `load-failed` for the ones that fail), ticks the panel (which pumps the services and the track loader), publishes each deck's track, waveform, structure, header text, grid/phrase identities and cached saved-cue metadata (the per-deck cache reloads only on a track load, cue-bank change or cue revision, keeping its previous metadata if a read fails) and emits `deck-changed`, forwards queued cover requests to the artwork worker and emits `artwork-changed` for finished results, drains OS media-key commands and publishes the lead deck's now-playing state when it changes, and announces a recording that stopped and a stem queue that emptied; with `--ui-drive-out`, every third tick (10 Hz) it rewrites the state file from `DjEngine::snapshot()` | when `run` sets its stop flag after the window closes; it is joined |
| Media | `om-ui-media` | owns the OS media backend (`souvlaki`): applies the latest now-playing state sent by the control thread and delivers media-key commands through its callback; starts once the Tauri setup hook has the window handle (Windows needs it) | when `run` closes the control thread and drops the media session's request channel; detached, so a blocking desktop service cannot hold up exit |
| Notify | `om-ui-notify` | desktop notifications through `notify-rust`: one bounded queue of notices from the control thread, sent off-thread so a slow or absent desktop service never blocks the loop; disabled in `--smoke`, `--ui-bench`, `--ui-drive-out` and demo runs | detached; exits when the control loop drops its sender |
| Watchdog | `om-ui-smoke` | smoke and bench runs only: waits for `ready` (60 s) or the bench report (60 s plus the bench length) | when the signal arrives; on timeout it exits the app with code 1 |

Nothing in the web window runs on the audio thread or waits on a plugin.

## Commands and events

| Name | Signature (front end) | Returns |
|---|---|---|
| `theme_css` | `themeCss()` | the `:root` block of `--om-*` variables |
| `window_resized` | `windowResized(width, height)` | records the window's size; returns the new `:root` block when that changed the density, else null |
| `save_notice` | `saveNotice()` | why the last settings change was not saved, else null; the front end asks once a second and shows it in the top bar and in Settings |
| `run_config` | `runConfig()` | `{ smoke, benchSeconds, fpsCap, banner, hud, drive }`: `banner` the mock-device notice or null, `hud` whether the frame counter shows, `drive` a `--ui-drive-out` run |
| `ready` | `ready()` | nothing; marks the front end ready, and a smoke run exits 0 |
| `smoke_play` | `isSmokePlay()` | whether a smoke run must start deck A through `control` first (true with a library) |
| `bench_done` | `benchDone(stats)` | nothing; checks and writes the bench report, then exits 0, or 1 when refused |
| `waveform_style` | `waveformStyle()` | `{ fill, playedBrightness, minHalfPx }` |
| `strip_ink` | `stripInk(deck)` | the deck's `StripInk` (including `pending` colour and `pendingAlpha` for the dim placeholder over waveform audio not analysed yet); an error for an unknown deck |
| `controls` | `loadControls()` | key to `ControlSpec`; loaded once, retried after a failure |
| `control` | `control(key, value)` (sends `{ id, value }`) | nothing, or the dispatch error |
| `start_stream` | `startStream(onSnapshot)` (sends a `Channel`) | nothing; packets arrive on the channel |
| `deck_info` | `deckInfo(deck)` | `DeckInfo`; an error for an unknown deck |
| `artwork` | `artwork(trackId)` | raw bytes: generation, kind, width, height and image bytes (none while loading) |
| `deck_peaks` | `deckPeaks(deck)` | `{ generation, bytes }`: the peaks generation and the packed peaks |
| `ui_layout` | `uiLayout(map)` | nothing; `--ui-drive-out` runs only (else an error): checks the layout map (see Driving the window) and writes it with every control's spec |
| `audio_settings` | `audioSettings()` | the Audio page: choices and current pick (`AudioPage`); an error where the run has no settings host |
| `audio_change` | `audioChange({ field, value })` | applies one edit (saved to the preferences file and pushed into the engine), returns the page afterwards, or the refusal text |
| `appearance_settings` | `appearanceSettings()` | the Appearance page: themes, current theme, density (`automatic`, `roomy`, `compact`) |
| `appearance_change` | `appearanceChange({ field, value })` | applies one edit (saved; theme switched in the composition), returns `{ page, css, stripInks }`; the shell keeps the new theme for `theme_css` and `strip_ink` |
| `automix_settings` | `automixSettings()` | the Automix page: enable, style and length choices, queue source, smart pick, tempo gap, autostart (`AutomixPage`) |
| `automix_change` | `automixChange({ field, value })` | applies one edit (stored, pushed to the running controller and queue, saved), returns the page; the top bar's switch and length chip use it too |
| `automix_queue`, `automix_choose_next` | `automixQueue()`, `automixChooseNext(trackId)` | the Automix page's Up next list (order, candidates, skips, waiting analyses), polled each second; choosing the next track (`null` undoes) |
| `automix_playlists` | `automixPlaylists()` | the library's playlists for the queue source, `Folder / Name`; an error when no library is open |
| `sync_settings` | `syncSettings()` | the Sync page: mode, mode choices with notes, what keeps sync on (`SyncPage`) |
| `sync_change` | `syncChange({ field, value })` | applies one edit (pushed to the engine, saved), returns the page |
| `record_settings` | `recordSettings()` | the Recording page: folder, default folder, format choices, low-disk stop (`RecordPage`) |
| `record_change` | `recordChange({ field, value })` | applies one edit (stored, pushed to the recorder for the next recording, saved), returns the page |
| `library_prefs` | `libraryPrefs()` | `LibraryPrefs`: scan-on-start, scan interval and maximum |
| `library_prefs_change` | `libraryPrefsChange(change)` | synchronous command (main thread, settings host): saves one clamped scan preference and returns `LibraryPrefs` |
| `library_apply_scan_interval` | called by `libraryPrefsChange` after an interval edit | async command: pushes the saved interval to the running library off the main thread |
| `library_locate_track`, `library_remove_track` | `libraryLocateTrack(trackId, path, window)`, `libraryRemoveTrack(trackId, window)` | points a missing track at a chosen file (re-reads tags/hash) or removes it from the library; answers with `LibraryView` (which now carries `notice` when the library is temporary in memory) |
| `library_sources` | `librarySources()` | `View<LibrarySources>`: watch folders, scan status, importer names and `ImportState` (`idle`, `reading`, `waitingForScan`, `writing`, `done`, `failed`) with a bounded problems list |
| `library_sources_change` | `librarySourcesChange(change)` | adds/removes a watch folder, rescans or starts an import; returns the updated `View<LibrarySources>` |
| `header_state` | `headerState()` | the top bar's Automix strip, latency readout, loudness meter, Record and On air buttons, 10 Hz |
| `loudness_reset` | `loudnessReset()` | nothing; the integrated loudness, the range and the true peak start again |
| `automix_enable`, `automix_length`, `automix_press`, `record_toggle` | `automixEnable(on)`, `automixLength(beats)`, `automixPress(action)`, `recordToggle()` | the strip's switch, length chip and Start/Skip/Cancel, and Record; the first two edit the Automix settings through the settings host |
| `load_file` | `loadFile(deck, path)` | nothing (queued for the control thread); an error for an unknown deck |
| `sampler_state` | `samplerState()` | `SamplerState`: the eight pads, the selected pad's caption and the ranges of its controls |
| `sampler_press`, `sampler_release` | `samplerPress(pad, velocity)`, `samplerRelease()` | nothing; a press selects the pad and holds it until the release (a gate pad plays while held) |
| `sampler_select`, `sampler_cycle_mode`, `sampler_set_gain`, `sampler_set_pitch`, `sampler_load`, `sampler_clear`, `sampler_stop_all` | `samplerSelect`, `samplerCycleMode`, `samplerSetGain`, `samplerSetPitch`, `samplerLoad(pad, path)`, `samplerClear`, `samplerStopAll` | nothing, or why the bank refused; the reason also shows in the strip's caption |
| `stems_state` | `stemsState(deck)` | `StemsState`: live or not, cached, the separation label and progress, the note, the four stems |
| `stem_volume`, `stem_filter`, `stem_mute`, `stem_solo`, `stem_all_on` | `stemVolume(deck, stem, gain)` and the like | nothing; through `om_ui::stem_binding::StemBinding` (solo restores the mutes from before it) |
| `stem_toggle`, `stem_prepare` | `stemToggle(deck)`, `stemPrepare(deck)` | nothing (queued for the control thread, which owns the library and the stem host); a refusal (a playing deck, no cached set, no model) shows as the stems note |
| `stems_settings`, `stems_settings_change` | `stemsSettings()`, `stemsSettingsChange(change)` | `StemsPage`: the saved prefs (cache cap, auto-prepare, auto-load, live stems, device and live tier) with the host's facts (model state, licence text, cache size, jobs in flight, live state and choices); a change saves the prefs and pushes the cap, auto-prepare and live settings to the stem host |
| `stems_live_retest` | `stemsLiveRetest()` | the refreshed `StemsPage` after measuring live-stem speed again past the stored result |
| `stems_accept_download`, `stems_cancel_download`, `stems_clear_cache` | `stemsAcceptDownload()`, `stemsCancelDownload()`, `stemsClearCache()` | `stemsAcceptDownload` and `stemsCancelDownload` return nothing; `stemsClearCache` returns how many stem sets were removed; all run on the control thread through the library panel, and the page refetches `stemsSettings` |
| event `sampler-state` | `onSamplerState(cb)` | `SamplerState`, when it changed |
| `fx_state` | `fxState()` | `FxRack[]`: the master rack, then one per channel |
| event `fx-state` | `onFxState(cb)` | one `FxRack`, when it changed |
| event `stems-state` | `onStemsState(cb)` | `StemsState` of one deck, when it changed |
| event `deck-changed` | `onDeckChanged(cb)` | `{ deck, generation }` |
| event `artwork-changed` | `onArtworkChanged(cb)` | `{ trackId, generation }` |
| event `load-failed` | `onLoadFailed(cb)` | `{ deck, file, reason }` |

The window's capability (`capabilities/default.json`) grants `core:default`, `dialog:allow-open` and `dialog:allow-save` to the `main` window for the system file and folder dialogs (track Load, library watch folders and import, recording folder, sampler pads and map import/export, `tauri-plugin-dialog`); the app's own commands are allowed by `tauri-build`. The content security policy in `tauri.conf.json` allows only the app's own scripts, styles, fonts and images, inline styles (`style-src 'unsafe-inline'`), `blob:` object URLs for cover art (`img-src 'self' blob:`) and the IPC endpoint.

## Rendering, as implemented

- **One shader for the zoomed lanes.** One WebGL2 canvas and one program (`waveform/shader.ts`, `gl.ts`) draw every deck's lane: one full-lane quad per deck, placed by the viewport. The shader picks a peak level for the zoom (`view.ts`, `pickLevel`) and takes the maximum over up to eight points per pixel. It draws the well, the body in the deck colour, the high band over it (body × high, so never taller than the body), the beat grid (bar lines stronger than beat lines; beat lines only when at least 10 px apart) and the playhead fixed at the centre. The canvas is drawn only when a lane moves, so its context keeps the drawing buffer (`preserveDrawingBuffer`, `CONTEXT_OPTIONS`): without it WebKitGTK showed a stopped deck's lane blank once it re-composited the page.
- **Peaks as a texture.** Each deck's levels are uploaded as one RGBA8 texture 4096 texels wide, each level starting on its own row. A lane uploads once per waveform: only when the deck's `peaksGeneration` moves, never for a hot cue or title change, and it stops drawing the old track's peaks as soon as the info names a new waveform.
- **The overview** is a 2D canvas drawn once per track and size; its played shade and playhead move by CSS transform.
- **DOM overlays by transform.** Bar numbers (64 pooled elements per lane), cue flags (8 per lane) and structure sections move with `translate3d` and show or hide only when that changes; a bar number's text is written only when its number changes. Structure sections come from `deck_info.sections` (`sections.ts` geometry, `sectionLayer.ts` per-lane binding and layout cache): bands and edge lines sit behind the waveform markers, labels sit in a clear band between visible cue flags and bar numbers, inside their own section and dropped on narrow sections; their element bindings survive an unchanged-count `deck_info` refresh, their geometry cells are reused while moving and only changed styles are written (no DOM style reads), and a stationary frame reuses the cached layout. Tauri draws cue flags in one row today; the reserved row count is ready for stacked rows. Meters move one cover per bar with `scaleY`, fall at most 3% of the height per frame, and are written only when they moved more than 0.3%.
- **One frame loop.** `ticker.ts` runs the one `requestAnimationFrame` loop: the lanes run every frame; the meters, the overview and the deck read-outs (elapsed, remaining) are woken by a snapshot or an input and stop when idle. Knobs and faders follow the snapshot through Svelte's own updates.
- **Skip unchanged frames.** The lanes draw only when a lane's position or zoom changed, or after new data or a resize.
- **Frame cap.** The lanes draw at most `--ui-fps-cap` times a second (default 60, 0 uncapped), with 2 ms slack (`view.ts`, `shouldDraw`). The cap applies to the lanes only.
- **Text only on change.** Read-outs go through `dom.ts` (`setText`, `setStyle`), which write only a changed value. Values that only assistive technology reads are paced: meters at most every 250 ms, the overview position once a second.
- **Interaction.** Dragging a lane scrubs (sent as `deck<d>.seek`); the wheel steps through discrete zoom levels (scrolling up narrows, scrolling down widens). Each deck's plan comes from its track: phrase counts (`1/2`, `1`, `2`, `4`, `8` phrases, default one phrase), else bars (`1`, `2`, `4`, `8`, `16` bars, default four bars), else fixed seconds (`4`, `8`, `16`, `32` s, default `8` s); both lanes share one plan (the highest-ranked loaded plan, phrase over bar over fixed seconds, with earlier-deck tie-break) so one time scale and label describe the view. Clicking or dragging the overview seeks. Each lane also takes keys (see Accessibility): a key's seek goes through the same scrub hold and send as a drag's, and its zoom changes the same shared step.
- **Top bar.** The mock-device notice (`run_config().banner`, the text of `om_ui::labels::Notice::Demo`, which points at the Settings button), centred, one line, `role="status"`, cut with an ellipsis; nothing when null. GPUI's rule (the removed `gui.rs`): every run here is on the mock device, and a demo run (`flags::demo_run`: `--demo-library`, `--demo-scene`, `--demo-map`, `--demo-automix`, `--demo-record`) shows none. A frame counter (`NN fps · N.NN ms`, drawn frames and mean work) shows only when `run_config().hud` is true (`--ui-bench` or `--debug-panel`); otherwise the ticker makes no counter window, so nothing is counted, formatted or written. It is hidden from assistive technology.
- **Latency readout** (`lib/header/LatencyReadout.svelte`): `11 ms  0 dropouts`, the text of `om_ui::labels::latency_text`. The time is the block plus what the device adds (`AudioStats::output_path_ms`), because the device's own figure leaves the block out and can read 0. Dropouts are callbacks that ran over their budget plus the underruns the backend reported (one glitch can count twice). `running` says whether a device plays, and `notice` (a lost output, or a stand-in for the stored one) shows in the notice area, before the broadcast and launch messages when nothing plays. It turns to the warning colour after a dropout or when no device is open (`No audio`); the full figures are in its tooltip.
- **Loudness meter** (`lib/header/LoudnessMeter.svelte`): the LUFS button shows the momentary loudness of the master and a lamp that lights when the true peak passed -1 dBTP or the meter lost frames. It opens a panel with the momentary and short-term bars, integrated loudness, range, true peak and Reset. The panel stays open until the button or Escape inside it closes it. The meter runs from the window's start.

## Front-end map

All under `crates/om-ui-tauri/web/src/`.

| Module | What it does |
|---|---|
| `main.ts`, `App.svelte`, `app.css` | Mounts the app; start order (run config, theme, controls, first paint, stream, `ready`, bench); the page grid; the `@font-face` rules and base styles |
| `lib/packet.ts` | Packet decode |
| `lib/clock.ts` | Playhead interpolation |
| `lib/ipc.ts` | Every command and event, typed |
| `lib/ticker.ts`, `lib/hud.ts`, `lib/paint.ts`, `lib/dom.ts` | The frame loop, the frame counter (`HudWindow`, made only when the run shows it), waiting for the first paint, write-on-change helpers |
| `lib/bench.ts` | Frame recorder and the bench summary |
| `lib/drive.ts` | The `--ui-drive-out` layout map: every `data-control` element's rectangle |
| `lib/theme.ts` | Puts the theme CSS in its style element |
| `lib/artwork.ts`, `lib/artworkCache.svelte.ts`, `lib/Artwork.svelte` | The `artwork` answer decoder and alt text, the shared `ArtworkCache` (requests by track id, `artwork-changed`, object URLs released with the last viewer) and the cover tile with its placeholder |
| `lib/loading.svelte.ts` | The Load button's file dialog and desktop file drops onto decks |
| `lib/header/` | `Header`, `AutomixBar`, `LatencyReadout`, `LoudnessMeter`, `RecordButton`, `BroadcastButton`, `header.svelte.ts` and `keys.ts` (`r` toggles recording unless a text field has focus) |
| `lib/decks.svelte.ts` | Per-deck track info and ink, reloaded on `deck-changed` |
| `lib/peaks.ts` | The `deck_peaks` answer and `PeakSync`: when peaks are fetched (a new `peaksGeneration` only) and which answer is shown |
| `lib/meter.ts` | Meter scale, zones, fall and write threshold (`om_ui::meter::MeterScale`) |
| `lib/a11y.ts` | Accessible names and value texts |
| `lib/format.ts` | Read-out formatting |
| `lib/controls/` | `Knob`, `Fader`, `Button`, `Meter`; `readout.ts` (a knob's printed value, `om_ui_bridge::caption_text`), `drag.ts` (drag travel and Shift's fine mode, hold while the engine catches up), `keys.ts` (slider keys, through the law), `range.ts` (value and travel through the spec's `law`), `snap.ts` (a dragged knob's detent pull) |
| `lib/deck/` | `DeckHeader`, `Overview`, `DeckPanel`, `DeckTag`, `HotcuePads`, `LoopRow`, `Transport`; `overview.ts`, `pads.ts` |
| `lib/mixer/` | `Mixer`, `ChannelStrip` |
| `lib/sampler/`, `lib/instruments.svelte.ts` | `SamplerStrip` (the pad drawer over the foot of the waveforms: a 4x2 grid, keys 1 to 8, mode, stop, load by dialog or drop, clear, gain and pitch), `pads.ts` (key to pad, read-outs); `Instruments` follows `sampler-state`, `stems-state` and `fx-state` |
| `lib/fx/` | `FxStrip` (the racks around the master), `FxPanel` (one rack: unit picker, On, mix, parameters, tempo), `fx.ts` (rack order, names, which units are on) |
| `lib/settings/` | `SettingsOverlay` (Audio, Appearance, Library, Sync, Automix, Recording, Broadcast, Turntables, Video, Connector, Discord, Lighting, Timecode, Laser, DMX, OSC, Link, MIDI, Mapping, Plugins, Stems pages), shared `Pager`, `devices.ts` for MIDI/Mapping/Plugins |
| `lib/settings/LightingPage.svelte`, `lighting.ts` | The Lighting settings page and its pure helpers |
| `lib/settings/DmxPage.svelte`, `OscPage.svelte`, `outputs.ts`, `outputs.css` | The DMX and OSC settings pages, their pure helpers and shared styles |
| `lib/settings/LinkPage.svelte`, `link.ts` | The Ableton Link settings page and its pure helpers |
| `lib/settings/StemsPage.svelte` | The Stems settings page: model state, licence and Accept and download, cache cap, auto-prepare, auto-load (from the next start), Clear stem cache, and the Live stems section (state line, Split stems while playing, Processor, Quality, memory use, Test speed again) |
| `lib/settings/LibraryPage.svelte` | The Library settings page: scan preferences, watch-folder list, rescan, file/folder import, progress and bounded problems |
| `lib/deck/StemsPanel.svelte` | The deck's Stems tab: Load stems or Stems off, Prepare, All on, and per stem mute, solo, volume and filter. In a deck column of 400 px or less (windows up to about 1500 px wide) the deck's tabs take a row of their own and the Stems tab covers the loop row, which stays on Cues |
| `lib/waveform/` | `Waveforms.svelte` (lanes and overlays), `LaneSlider.svelte` and `sliders.svelte.ts` (each lane's keyboard slider and what it shares with the lanes), `gl.ts`, `shader.ts`, `view.ts` (zoom plans and fallback, level choice, grid, frame cap), `sections.ts` (section band/label geometry), `sectionLayer.ts` (section element bindings and layout cache), `scrub.ts`, `lanekeys.ts` (`laneKey`: what a key does to a lane) |
| `lib/icons/` | `icons.ts`, `Icon.svelte`, `LICENSE-LUCIDE` |
| `lib/library/` | The library browser: `Library.svelte` (toolbar, toolbar name box, status and analysis line, keys, main width, busy gating and naming restore), `Sidebar.svelte` (selectable lines, headings from `selectable`, keyboard navigation), `TrackTable.svelte` (virtualised container-width rows, the Art column's cover tiles and the title's deck mark), `TrackDetail.svelte` (selected track pane), `History.svelte` (recent plays table, Newer/Older pages, empty/error states), `browser.svelte.ts` (the view and its row window), `search.ts` (`SearchSession`: debounce, commit, stale-reply guard, busy gating `whenIdle`, cleanup; naming-box restore), `history.ts` (played/date labels, paged counts, load gate), `sidebar.ts` (sidebar key movement), `ipc.ts`, `rows.ts` (row window, column widths, detail threshold, sort glyph) and `drag.ts` (pointer drags of tracks and playlists) |

Layout: a top bar, the two deck headers (with their overviews), the waveform lanes, then deck A's panel, the mixer and deck B's panel. Source order is deck A, mixer, deck B, which is the reading and Tab order; each lane's keyboard slider sits in the source right after its deck's header (so after its overview) and is laid over its lane in the waveforms row.

Deck B is deck A's mirror image, as in GPUI, by layout only (a `mirrored` prop that switches grid areas or the flex direction): both decks have one source order, so Tab and a screen reader meet header, overview, lane, tempo fader, read-outs, hot cues, loops and transport in the same sequence on each. There is no automated tab-order test (Vitest runs without a DOM); the check is that `DeckHeader`, `DeckPanel` and `Transport` branch on `mirrored` only in classes, never in markup.

- Header: deck A has its letter at the outer (left) edge, then title and artist, then Key, BPM, Bar (`bar.beat`) and Remain reading towards the centre; deck B has Remain, Bar, BPM and Key from the centre, then title and artist right-aligned, and its letter at the outer (right) edge. The text inside each read-out reads left to right on both; deck B's are left-aligned where deck A's are right-aligned.
- Panel: the tempo fader on the outer edge, with no read-out of its own (it keeps its value text); the read-out row (deck tag, BPM, Pitch, Elapsed) runs from the outer edge on both decks, right-aligned on deck B. The pitch shows once, there, beside the BPM, as GPUI shows it once.
- Transport row: deck A Cue, Play/Pause (the wider track), Sync; deck B Sync, Play/Pause, Cue, so Play and Cue are on each deck's outer side.
- Hot cue pads (1 to 8) and loop sizes (1/4 to 32) read in the same order on both decks, as in GPUI.

## Accessibility, as implemented

| Control | Role and name | Value text | Keys |
|---|---|---|---|
| Knob (trim, EQ, filter, master) | `slider`, "Channel A high EQ", "Master gain" | The reading under the label, spoken with its unit and sign in words (`spokenText` in `controls/readout.ts`, from the spec's `readout`): `0 dB`, `plus 3 dB`, `minus 3.5 dB` (tenths of a decibel), `minus infinity`, `kill`, `off`, `low-pass 40 percent`; the visible caption stays GPUI's (`+3`, `-inf`, `KILL`, `LPF 40%`) | Arrows 1% of travel (Shift 10%), Page Up and Down 10%, Home and End the ends, Delete or Backspace the default; double-click the default. A drag of trim, EQ or filter sticks to the detent within its `snap` width once the value has moved, as in GPUI. Shift held at the press makes the whole drag fine, as GPUI's `begin_drag_fine`: a tenth of the travel per pixel (`FINE_DIVISOR` 10) and no detent pull; Shift pressed or released mid-drag changes nothing. The master knob drags fine too, although GPUI dragged the master as a fader. Keys never stick, so one arrow step leaves the detent |
| Fader (channel, crossfader, tempo) | `slider` with `aria-orientation`, "Channel A fader", "Crossfader", "Deck A tempo" | `85 %` of linear gain; crossfader `centre` or `A 30 %`; tempo `+2.00 %` | As the knob, through the fader's law; the tempo fader ignores Delete, Backspace and double-click, as in GPUI. A channel fader draws its `ticks` (dB labels on the knob side, mirrored on deck B's strip); the tempo fader keeps evenly spaced marks |
| Overview | `slider`, "Deck A position"; disabled without a track | `1:02 of 2:04` | Arrows 1% of the track (Shift 10%), Page keys 10%, Home and End; no reset |
| Waveform lane | `slider`, "Deck A waveform"; after the deck's overview in the Tab order | `1:02 of 2:04`, at most once a second (at once after a key) | Left and Right one beat on a grid (`bpm` and `firstBeatFrame`), else 0.5 s; with Shift four beats, else 2 s; Home and End the track's ends; seeks clamp to the track as the scrub does. `+` or `=` zoom in one level and `-` out one level, `0` back to the shared plan's default level (the zoom is shared by both lanes, as the wheel's; if the shell's style failed, the local fixed-seconds plan keeps these keys and seeking working). Other keys, and any key with Ctrl, Alt or Meta, pass on. The focused lane draws the theme ring inside its edges |
| Cue, Play, Sync | `button`, "Deck A cue", "Deck A play" or "Deck A pause", "Deck A sync"; Sync has `aria-pressed`; Cue never stays lit | | Space or Enter |
| Hot cue pads | `button` in the group "Hot cues", "Deck A hot cue 3, set at 0:01.0" or "Deck A hot cue 3 \"Drop\", set at 0:01.0" when named, or "..., empty"; an empty pad never shows or speaks a stale stored label or colour | | Space or Enter sets or jumps; Delete or Backspace clears; Shift, Alt or Ctrl click clears |
| Loop sizes | `button` with `aria-pressed` in the group "Loop", "Deck A loop 1/4 beat" | | Space or Enter; a lit size ends its loop |
| Channel cue | `button` with `aria-pressed`, "Channel A headphone cue" | | Space or Enter toggles |
| Crossfader side | `group` "Channel A crossfader side" of three buttons with `aria-pressed`: Left, Thru, Right | | Space or Enter chooses |
| Phones knobs | `slider` in the group "Headphones", "Headphone mix, cue to master" and "Headphone level" | the mix in percent, the level as gain | As every knob |
| Meters | `meter`, "Channel A level", "Master level" | whole dB or `silent`, paced to 250 ms | |
| Regions | `section`s "Deck A track", "Deck A controls", "Mixer", "Waveforms"; channel strips and master are labelled groups | | Tab follows source order |

The zoomed lanes' canvas carries a text summary ("Scrolling waveforms of Deck A and Deck B, top to bottom, zoom 1 phrase"); bar numbers, cue flags, section labels, deck letters and the frame counter are hidden from assistive technology. Cover tiles: a loaded cover is an `img` with alt `Cover art for <title>`; an empty placeholder tile is hidden. Focus uses the theme's ring (`--om-focus-ring`, `--om-focus-border-width`). With `prefers-reduced-motion` the hover and press transitions are off; meters and waveforms keep moving. The mock-device notice is a `status`.

## Mixer strip and pads

**Headphone cue (#379).** Each channel strip ends in a wide `Cue` button (headphones glyph, lit in the deck's hue with a bar along its foot when on). The master column carries the `Phones` pair under the master knob: `MIX` (0 = cued channels only, 1 = master only) and `VOL` (unity detent). The ids are `mixer.ch<c>.pfl`, `mixer.cue.mix` and `mixer.cue.level`, with ranges from the `om-ui` `CueSection` model. Whether the cue is audible depends on the cue output chosen in Settings > Audio.

**Level meter (#154, product bar "a level meter beside them").** The channel meter stands directly beside the knob column (knobs, meter, fader on A; mirrored on B), so the level is read in the same glance as trim and EQ. It replaces the earlier knobs, fader, meter order. The fader's dB marks print towards the meter, so the fader keeps to the far side of its column.

**Pads: colour by identity or function (#155).** Every pad says what it is in words and glyph; colour only repeats that.

| Pad | Colour means | Label |
|---|---|---|
| Hot cue | the cue's stored colour (its identity), else the palette slot | number, stored name, time, flag |
| Loop size | the loop function (`padLoop` rule over the size); lit, the deck's hue says which deck | "Loop" heading and glyph, size in beats |
| Sampler | the pad's mode: `padOneShot`, `padGate`, `padLoop` (side bar, glyph; the playing bar) | key, sample name, mode word and glyph |

Function colours are theme tokens (`--om-pad-one-shot`, `--om-pad-gate`, `--om-pad-loop`), never a deck hue or signal red; a theme test holds each at 3:1 on the pad face. An empty sampler pad has no colour. None of this has been judged on a live display or with real sound; those checks are in the [hardware checklist](../testing/hardware-checklist.md).

## Icons

- Control glyphs: eight Lucide icons (ISC; `web/src/lib/icons/LICENSE-LUCIDE`), the same set the GPUI window drew from: `play`, `pause`, `refresh-cw` (Sync), `repeat` (Loop and loop-mode sampler pads), `flag` (a set hot cue), `headphones` (channel cue), `arrow-right` (one-shot pad) and `arrow-down-to-line` (gate pad). `icons.ts` holds each SVG's inner markup unchanged (24 px grid, 2 px stroke), taken from `gpui-kit-assets` 0.8.1 and recorded in `docs/legal/asset-provenance.csv`; `Icon.svelte` draws them in `currentColor`, hidden from assistive technology.
- App icon: `icons/openmixer-icon.svg` (48 px and up) and `icons/openmixer-icon-small.svg` (32 px and below), the OpenMixer DJ mark from the App Icon design comp (tile 15a) in the colours of the project website's favicon. `icons/render.sh` renders the `.png`, `.ico` and `.icns` files (librsvg, ImageMagick for the `.ico`, Python with Pillow for the `.icns`); do not edit the rasters by hand. The first `.png` in `tauri.conf.json`'s `bundle.icon` is the Linux window icon. The `.icns` has not been checked on macOS.

## Settings

The overlay (`lib/settings/`) opens from the top bar and closes with Escape, its Close button or a click on the scrim. Pages are listed in `SettingsOverlay.svelte`; the Audio page is the first.

- **Host seam:** `om_ui_tauri::SettingsHost` (`settings.rs`) is what the binary offers; `openmixer::gui_tauri_settings::TauriSettings` implements it over the same `om-ui` `AudioSettingsPage` and `SharedOutput` that GPUI's overlay used, then saves the preferences file and calls `apply_preferences`, as GPUI's `apply_changes` did. The composition holds library services that cannot leave their thread, so the host is not `Send`: `run` keeps it in a main-thread slot and the synchronous commands reach it there.
- **Appearance page:** theme and density switch live: the front end replaces the `om-theme` style block with the returned CSS and bumps `themeEpoch`, so the decks and the waveform lanes read their ink again. An `Automatic` density follows the live window size.
- **Saving:** demo runs write to the scratch folder's `preferences.json`, never the user's file (`prefs_save_target`); a preferences file that could not be read is left as it is.
- **Automix page, Up next:** `QueuePanel.svelte` lists what the queue has lined up, with a Play next button per track and the skip reasons ([automix.md](automix.md)).
- **Automix page:** `AutomixSettingsPage` over the composition's preferences, pushed into the controller through `AppAutomixSettings` (so a style, length, queue or tempo-gap edit applies to the running automix). The queue source is the whole library, the library browser's current search, or a playlist (listed through the control thread). The top bar's Off | On switch and length chip go through the same host, so the strip, this page and the preferences file always agree.
- **Sync page:** `sync_settings` / `sync_change` show and edit the engine's settings in use (a MIDI map can change them too), then store them. The mode names, their order and the notes come from `om_ui::settings` (`sync.rs`).
- **Recording page:** `RecordSettingsPage` with the folder (typed, or Browse), the format (16-bit, 24-bit, 32-bit float) and the low-disk stop; an edit reaches the next recording, not one in progress.
- **Turntables page:** enable, mode, deck, input device, input channel pair, record length, latency correction over `DvsSettingsPage` (`dvs_settings` / `dvs_change` / `dvs_devices`), a timecode WAV export (`dvs_export`, with a save dialog), and the live signal, position and calibration hints from `dvs_status`, polled four times a second while the page is open. The deck DVS drives also shows a chip with that status and the ABS / REL / INT switch. See [DVS](dvs.md).
- **Video page:** enable, a clip (typed, **File…**, **Folder…** or dropped on the deck's row) and start time for each of decks A to D, looping, output size and rate over `VideoSettingsPage` (`video_settings` / `video_change`), per-deck state from `video_status` (4 a second) and the mixed picture from `video_frame` (8 a second, only while video is on and the window is visible), and the output window's display, fullscreen and open/close (`video_output_*`). The output window (label `video-output`) mounts `VideoOutput.svelte` instead of the app. See [video](video.md).
- **Connector page (`--settings=connector`):** the switch, address, port, client limit and access token of the local connector over `ConnectorSettingsPage`, with its live status. `connector_settings` / `connector_change` carry the token (masked until Show) so it can be copied into a bot; the polled `connector_status` does not. See [connector.md](connector.md).
- **Discord page (`--settings=discord`):** setup steps, the switch, the music-rights notice, the bot token (saved in the system keychain, never sent back), the invite link (with the slash-command scope) and the voice and announcement channel IDs over `DiscordSettingsPage`, with the live status polled once a second (`discord_settings`, `discord_change`, `discord_status`). See [discord-bot.md](discord-bot.md).
- **Lighting page (`--settings=lighting`):** the console status header with a live strip preview, the 16-channel spectrum desk with **Source** (Live mix or Manual) and per-band colour pickers, mode cards (Auto, WLED effects or OpenMixer pixels), Set up WLED audio sync, pattern cards, and grouped Advanced output settings over `LightingSettingsPage`, with the status and live band meters polled about twice a second (`lighting_settings`, `lighting_change`, `lighting_status`, `lighting_setup_audio_sync`). See [lighting.md](lighting.md). **Find devices** (`lighting_discover`) searches by mDNS; `lighting_status` carries the search state and the devices found.
- **DMX page (`--settings=dmx`):** the switch and live packet count, protocol (Art-Net or sACN), node address, sACN priority and multicast, brightness, sensitivity, frame rate, automatic gain, the four deck colours and the fixture patch, over `DmxSettingsPage` (`dmx_settings`, `dmx_change`, `dmx_status`). A refused edit shows why and the controls return to what is stored. See [DMX](dmx.md).
- **OSC page (`--settings=osc`):** the switch and live bundle count, target host, port, update rate and the address scheme, over `OscSettingsPage` (`osc_settings`, `osc_change`, `osc_status`). See [OSC](osc.md).
- **Link page (`--settings=link`):** the switch, peers, leading deck and tempo, and the timing offset, over `LinkSettingsPage` (`link_settings`, `link_change`, `link_status`). See [Ableton Link](link.md).
- **Broadcast page:** server, mount, sign-in, stream details, bitrate and trusted certificate over `BroadcastSettingsPage`; `broadcast_settings` / `broadcast_change` never send the stored password back. The top bar's On air button (`broadcast_toggle`, `HeaderState.broadcast`) sits beside Record. See [broadcasting.md](broadcasting.md).
- **Library page:** scan preferences use the `SettingsHost` main-thread slot, with interval changes pushed to the running library; watch folders, scan state and imports use the asynchronous control-thread `library_sources` and `library_sources_change` commands, so polling does not block drawing. See [Library browser](#library-browser) for import phases and write coordination.
- **MIDI, Mapping and Plugins pages:** `om_ui_tauri::DevicesHost` (`devices.rs`) is their seam, reached through `SettingsHost::devices`; `openmixer::gui_tauri_devices::Devices` implements it over the same `om-ui` logic the GPUI tabs used (`MidiSettingsPage`, `MappingEditorPage`, the plugin host over the composition). Every call answers with the whole page and an optional notice, so the front end holds no state of its own (`lib/settings/devices.ts`, `pager.svelte.ts`: calls run one at a time and a poll waits for an edit). The window attaches MIDI before the audio starts: the system backend on a real run, a mock controller under `--mock-device`, the smoke, bench and demo runs, and `--demo-map` (which also loads the demo map into the scratch folder).
  - *MIDI:* the input list (polled each second, so a controller plugged in with the page open appears), All inputs and per-device switches, the map file (load with a file dialog, load the current map, use the default) and MIDI learn for the `learnable_targets` (every mappable control, in groups by deck, channel and feature, with a search box; Enter in the box starts the learn, Escape clears it); a learn that ends saves the live map and says so, or says no control arrived.
  - *Mapping:* the binding table with its filter, the edit form (the parse error shows as it is typed, and Apply refuses the same form), add, duplicate, delete, learn selected or new (the same searchable target list), undo and redo, save, import and export through file dialogs, reset (asks first), conflicts with keep-first or keep-second, and the MIDI monitor (polled twice a second).
  - *Plugins:* a slot per deck and on the master (choose a loaded plugin or built-in, bypass, remove) stored in `plugins.slots` and reattached after a load, a folder reload and a restart; loaded plugins with their name, fault, cost and latency, an own-window button, a generic parameter panel with a slider and reset per parameter, unload; load errors and refused registrations with the count in the notice; skipped files with **Try again**; the crash warning that the music stops if a plugin crashes; the built-ins; the folder reload; and with the `clap` feature the CLAP consent (standard folders, the in-process warning, withdraw acceptance) and the `.clap` files found. `--no-plugins` starts with nothing loaded and says so on the page. A plugin's own window opens by `plugin_window.rs`: embedded in a window of its own on X11, floating on Wayland, else the parameter panel; container resizes are forwarded to the plugin. That window code is unverified on a display, as it was under GPUI (ADR 0007).
- **Theme refresh:** Plugin themes are counted on the Plugins page; loading a plugin does not refresh the theme list in Appearance until the next start.

## Loading tracks

- **Front end** (`lib/loading.svelte.ts`): the Load button calls the dialog plugin's `open` with an Audio filter (`AUDIO_EXTENSIONS`); a drop comes from the webview's native drag-and-drop event (paths and position), and `deckAt` picks the deck from the `data-deck` regions (deck headers, panels and waveform lanes). While a file is dragged over the window, that deck's header is outlined in its hue. Either way `loadFile(deck, path)` is called; a failure shows in the deck header in place of the artist (`--om-warning`) for six seconds.
- **Shell**: `load_file` only queues the request (`Decks::request_load`); the control thread, which owns the library services, runs it on its next tick (`Decks::run_loads`). Without a library every load fails with "no library is open".
- **Loader** (`om_ui::library::TrackLoader::load_file`): a file the library does not hold yet is added first (`Ingestor::ingest_one`), so it is analysed like any other (grid, waveform, key) and keeps its cues; then it loads as that track. A playing deck refuses ("deck is playing"); an unreadable or unsupported file fails without touching the deck.

## Library browser

The band under the decks (the top bar's Library button hides it and the stage grows), at parity with the old GPUI library: a sidebar tree (All tracks, Playlists with nested folders, Watch folders, Prep queue), a search box, a sortable track table with the Camelot tint, a toolbar (Copy, Analyse, Split stems and Cancel stems when a stems host is attached, New, Rename, New folder, Delete playlist, Remove from playlist) and a status line with the analysis display.

- **Behaviour is `om_ui::library::hub::LibraryPanel`'s** (search, sort, selection, playlists, loads, the key rules); `library.rs` only names it for the wire. The panel is not `Send`, so each `library_*` command hands the control thread a closure over it (`LibraryQueue::call`) and waits up to 5 s for the answer; the closure runs within one control tick (about 33 ms). With no library every call fails with "no library is open"; the band then says the library could not open.
- **One answer, the whole view.** Every command returns a `LibraryView`: the sidebar lines, the columns (the Stems column only with a stems host), the search and name box text, the status line, the sort, the selected rows, the prep queue's counts, the first selected track's analysis, the selected track's detail, the history view when History is open and the rows asked for (`window: { first, count }`, at most 200). The front end keeps no second copy of the library; it asks again every 400 ms while the band is open, so analysis results and scans appear on their own. The commands the band uses are `library_view`, `library_search`, `library_clear_search`, `library_select_sidebar`, `library_sort`, `library_select_row`, `library_key`, `library_activate`, `library_load`, `library_history_load`, `library_history_more`, `library_history_newer`, `library_analyse`, `library_stems`, `library_name`, `library_delete_playlist`, `library_remove_from_playlist`, `library_drop_on_playlist`, `library_drop_playlist`, `library_drop_on_row` and `library_copy`.
- **The table is virtual and container-aware.** The front end asks for the rows in the viewport plus six (`rows.ts`, `rowWindow`); a row is absolutely placed in a spacer as tall as the whole list. Widths are from the shell's column list: fixed widths as given, Title and Artist share the rest, Genre and Added show when the measured table container is wide enough (not the window width). The track detail pane sits beside the table only when the main column itself is at least 920 px (`detailFits`), so the table still has room at 1280 px; it shows track, artist, album, genre, year, duration, BPM, key/Camelot, rating, play count, added/last played dates, comment and path.
- **Search is as-you-type with a debounce (`search.ts`, `SearchSession`).** Keystrokes wait 120 ms before `library_search` runs; Enter cancels the debounce and commits at once, Escape clears the query and returns focus to the card. Leaving the box does not flush an older query ahead of a row click (that would select a row index from the stale result list). While a query is pending or in flight, `SearchSession.whenIdle` gates row selection and activation, sorting, sidebar navigation, row/playlist drags and drops (so stale row indices never reach `library_drop_on_row`), Copy, Analyse, stems, naming/playlist buttons, Delete/Remove, History Load and paging, table/window updates and table keys; those toolbar buttons, sidebar rows and sortable headers show disabled styling, and `aria-busy` marks the band. A newer keystroke invalidates replies in flight, and unmount or hiding cancels the timer and drops replies. When the playlist name box closes, the search box is restored to the library query (not the playlist name) and the card takes the keyboard, so the next Enter cannot search the name. `/` focuses the box (the query runs debounced), rows carry the shell's count and status line. `library_search` takes `text` and `window`; commit is the front end's Enter meaning rather than a wire flag.
- **History view.** Selecting History shows recorded `play_history` rows newest first (track joined in, played time, artist, BPM/key/length, recorded deck, on-deck mark, and any unplayable reason), with an empty state and a read-error alert when the history table cannot be read. History is paged: `HISTORY_PAGE_SIZE` is 100 rows per page; `HistoryView` carries `limit`, `offset`, `total`, `entries` and `error`. **Older** (`library_history_more`) and **Newer** (`library_history_newer`) move one page at a time, so every play stays reachable while the payload, DOM and serialization stay bounded to one page. The query is backed by the `idx_play_history_recent (played_ms DESC, id DESC)` migration (schema v9); schema v10 adds a trigger-maintained `history_revision` counter on `tracks` and `play_history`. The cache key fingerprints that revision plus page and live deck/unplayable markers, so play inserts/deletes and track metadata edits (title, artist, analysis, rating) invalidate the cached rows, while unrelated writes (playlists, cues, ...) do not and an unchanged 400 ms poll runs no `COUNT(*)`, no join and no row clones. `play_history_count` joins `tracks` like the page query, so orphan play rows cannot make the total exceed the reachable rows. Leaving History resets the page and cache, so returning opens page 0 (newest plays); the front end's `PageGuard` keeps one Older/Newer request in flight and disables paging while it runs. Rows carry their global `aria-rowindex` (offset + row + 1) against `aria-rowcount`, the summary is the single live region for the shown range, and the footer names the page number. The wire layer keeps a `SharedHistory` DTO (an `Arc`) keyed by the panel instance and cached-view stamp, so an unchanged poll reuses it instead of rebuilding/cloning entries. Each row has a keyboard-reachable **Load** button (double-click and dragging to a deck also work); the front end's `LoadGate` coalesces a rapid duplicate Load click or double-click (the shell does not itself suppress a second load request if one is sent), a stale or missing track leaves an error status, and the paging footer says which range of the total is shown.
- **Sidebar targeting is by identity.** A click sends `kind`, `playlist_id` and `path` to `library_select_sidebar`, not the flattened line index, so a tree change between render and click cannot retarget it. Headings come from `selectable`; selecting a folder clears the table (it holds playlists, not tracks), shows the folder in the status line and makes Rename/Delete target it. Sidebar buttons support ArrowUp/ArrowDown/Home/End and expose `aria-current` on the selected line.
- **Rows** show: the selected tint (slate), the loaded deck's letter and edge, a dashed edge and the reason in words for a track that would not load, the key-compatibility tint (stronger when the tempo fits too) and an ellipsis while a track is queued or analysing.
- **Loading.** Double-click or Enter loads into the suggested deck (`LibraryPanel::activate_row`); a row dragged onto a deck loads there (`library_load`); in History, double-click, Enter or the row's Load button loads that play's track (`library_history_load`); the reason a load failed is the status line's.
- **Dragging is by pointer** (`drag.ts`), not the webview's drag and drop, which Tauri takes for file drops. A press on a row or a playlist becomes a drag after 5 px; the target under the pointer (`data-drop` or a deck's `data-deck`) is marked with `data-drop-hot`. Tracks go to a deck, a playlist or a row of the open playlist (reorder); playlists and folders go to a folder or the Playlists heading.
- **Keys** while no text box has the keyboard: Up and Down move the selection, Enter loads it, `p` prepares stems, `/` focuses the search box (typing runs the debounced search, Enter commits at once, Escape clears it and returns focus), Ctrl+C copies the selected tracks as text. In the sidebar, ArrowUp/ArrowDown/Home/End move focus between selectable lines; a heading is not focusable; History is not a table selection view (its rows have their own Load button and double-click load).
- **Settings → Library:** add and remove watch folders, rescan them, set scan-on-start and the scan interval, and import another DJ library from a file or folder. Supported formats come from the Rust importer registry, so adding an importer does not require a front-end format list. **Re-analyse old beat grids** queues tracks that only have a version 1 grid and moves their cues and loops with the new one ([sync.md](sync.md#old-beat-grids)); the result is shown as the page notice.
- **Import work:** reading runs on a worker with its own database connection. Before the atomic merge, the control thread pauses new folder scans, waits for an active scan to finish, and holds watched-folder edits. It defers replayable library writes and makes other edits fail quickly instead of stalling the 30 Hz loop. When the merge ends, queued scans resume. The page shows read, scan-wait and merge progress, plus a bounded report of skipped or invalid items.

## Installers

`tools/package.sh` builds the installers for the OS it runs on into `target/packages/<os>/`: Linux `.deb`, `.rpm` and `.AppImage`; Windows `.msi` and setup `.exe` (from Git Bash); macOS `.app` (zipped) and `.dmg`. It runs `npm ci` and `npm run build` in `web/`, builds `openmixer` with `--release --no-default-features --features gui-tauri` (plus `realtime-dbus` on Linux), so the app opens this window with no flag and carries no GPUI. On Windows and macOS it then runs that release binary with `--mock-device --smoke` and stops if it fails (the installers themselves are not installed or launched). The smoke is a pre-release check: `package.yml` sets `OPENMIXER_SMOKE=0` on pull requests, so it runs on a `v*` tag or by hand. It then runs the Tauri CLI's `tauri bundle` (pinned in `web/package.json`) with `tauri.bundle.json` merged over `tauri.conf.json`. `mainBinaryName` there points the bundler at the workspace's `openmixer` binary; the base file keeps `bundle.active` off, so plain cargo builds bundle nothing. `tauri.bundle.json` also bundles `LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.txt` and the font licences under `licenses/`, sets `bundleVCRuntime` on Windows, and `package.sh` adds the pinned ONNX Runtime CPU build for final releases (see [docs/packaging.md](../packaging.md) and [docs/releasing.md](../releasing.md)).

```bash
tools/package.sh                    # this OS, every bundle type
tools/package.sh --bundles deb,rpm  # some types
tools/package.sh --docker           # Linux packages in a Debian 12 container (tools/package/Dockerfile)
```

- `--docker` keeps its own target folder (`target/docker`), cargo registry, rustup and `node_modules` (Docker volumes named `openmixer-package-*`), so the host's stay untouched, and hands the files it wrote back to the calling user. `CARGO_BUILD_JOBS` passes through.
- macOS packages cannot be built on Linux or Windows. `.github/workflows/package.yml` runs the script on Ubuntu 22.04, Windows 2022 and the latest macOS (Apple silicon) on demand, on a `v*` tag and on a pull request that changes the packaging, and uploads the packages as workflow artifacts.
- The bundler rewrites `om-ui-tauri/Cargo.toml`'s `tauri` and `tauri-build` lines to `{ version = "2", features = [] }`; the file is kept in that form so a run leaves the tree clean.
- Every run writes `SHA256SUMS-<os>.txt` beside the packages (`tools/package/checksums.sh`).

### Versions and releases

The packages take the workspace version (`Cargo.toml`, also in `web/package.json`). A pre-release such as `0.1.0-alpha.2` is rewritten where a format refuses it: the `.msi` gets a numeric `major.minor.patch.build` (`alpha.N` is build N, `beta.N` 100+N, `rc.N` 200+N, the final release 999, so upgrades move forward), and the `.rpm` gets version `0.1.0` with release `0.alpha.2`, bundled in its own `tauri bundle` run. The `.deb` keeps `0.1.0-alpha.2`.

To release: follow [docs/releasing.md](../releasing.md) (versions to bump, pre-tag run, per-OS install checks, signing, legal gate). In short: bump the version in a pull request that also adds `docs/releases/v<version>.md` (the notes), merge it, and push the tag `v<version>` on `main`. The tag runs `pre-release.yml` (the heavy tests: workspace tests, the Tauri window under Xvfb, `onnx` and the 10-minute soak) beside `package.yml`, whose `release` job collects every OS's packages, checksums and signatures into a **draft** GitHub release (a pre-release when the tag has a `-`), with the notes file followed by GitHub's list of merged pull requests. Try the installers on real machines, check that the `Pre-release` run passed, then publish the draft by hand.

### Signing

Each step runs only when its keys are present, so a fork, a pull request or a machine without them builds the same packages unsigned.

| What | How | Keys (`package.yml` secrets; locally, environment variables) |
|---|---|---|
| Checksums, every OS | `SHA256SUMS-<os>.txt.asc`, a detached GPG signature | `GPG_PRIVATE_KEY` (armoured), `GPG_PASSPHRASE`; locally `OPENMIXER_GPG_KEY` (a key in your keyring) and `OPENMIXER_GPG_PASSPHRASE` |
| AppImage | A GPG signature embedded by the AppImage tool (Tauri's `SIGN`, `SIGN_KEY`) | The same key. Not with `--docker`, whose container has no keyring; its checksums are signed on the host |
| macOS `.app` and `.dmg` | Ad hoc (`signingIdentity: "-"`) without keys. With them, Developer ID signing and notarisation through an App Store Connect API key | `APPLE_CERTIFICATE` (base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_API_ISSUER`, `APPLE_API_KEY` (key id), `APPLE_API_KEY_P8` (the key file's text; locally `APPLE_API_KEY_PATH`) |
| Windows `.msi` and setup `.exe` | SignPath signs them in CI after the build, outside pull requests; the checksums are redone afterwards. The artifact configuration is `tools/package/signpath-windows-installers.xml` (slug `windows-installers`). The app inside the installer is not signed. `onnxruntime.dll` in 1.0 packages is signed before bundling with `OPENMIXER_WINDOWS_SIGN_COMMAND`, or by Tauri when a certificate/signCommand is set; the SignPath flow does not yet cover the embedded DLL (see [docs/releasing.md](../releasing.md)) | Secret `SIGNPATH_API_TOKEN`; variables `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG`, `SIGNPATH_SIGNING_POLICY_SLUG` |
| Provenance, every package | A GitHub build provenance attestation (Sigstore), outside pull requests | None (the workflow's own token) |

Checking a download:

```bash
sha256sum -c SHA256SUMS-linux.txt                       # macOS: shasum -a 256 -c
gpg --verify SHA256SUMS-linux.txt.asc SHA256SUMS-linux.txt
gh attestation verify OpenMixer_0.1.0_amd64.deb --repo massive-development/openmixer
```

- An ad hoc signed app is still blocked by Gatekeeper on first start: open it once, then choose **Open Anyway** in System Settings, Privacy & Security.
- Until the installers carry a signature with reputation, Windows SmartScreen shows "Windows protected your PC": **More info**, then **Run anyway**.

## Flags

| Flag | Values | Notes and errors |
|---|---|---|
| `--video-output` | | Opens the [video output window](video.md#output-window) at start. |
| `--no-plugins` | | Loads no plugin this run (C-ABI, CLAP or built-in) and says so on the Plugins page; stored slots and saved plugin state are kept for the next start. |
| `--ui=tauri` | | Accepted and ignored (the window is the default). |
| `--settings[=TAB]` | `audio`, `appearance`, `library`, `sync`, `automix`, `recording`, `broadcast`, `dvs`, `video`, `connector`, `discord`, `lighting`, `dmx`, `osc`, `link`, `midi`, `mapping`, `plugins`, `stems`, `about` | Opens the settings overlay on that page (the first without a value; case is ignored). An unknown tab is refused with the list of tabs. |
| `--ui-bench=SECONDS` | 1 to 600 | Records the lanes' drawn frames for that long after a 3 s warm-up from the first snapshot, writes the report and exits 0. The file is `OPENMIXER_BENCH_OUT` when set and not empty, else `ui-bench.json` in the scratch folder. Refused with `--smoke`, or out of range ("--ui-bench needs a whole number from 1 to 600"). |
| `--ui-fps-cap=N` | 0 to 1000, default 60 | 0 is uncapped. |
| `--debug-panel` | | Shows the frame counter in the top bar (`run_config().hud`); a bench run shows it too. |
| `--ui-drive-out=PATH` | a file in a folder that exists | For `tools/ui-drive.py`: the front end sends its layout map once the layout settles (and after a resize) and the shell writes it to `PATH`; the control thread rewrites the engine's state to `PATH.state` at 10 Hz. Refused without a path, for a folder, or when the folder is missing. Nothing is written without it. |
| `--smoke` | | Exits 0 ("openmixer tauri smoke ok") once the front end has received a valid packet, painted and called `ready`. With a demo library the front end first waits for deck A's track and sends `deck0.play`; the run fails unless the engine then reports deck A playing ("openmixer tauri control round trip ok"). Fails after 60 s without `ready`. |

## Driving the window

`tools/ui-drive.py` presses, drags, scrolls and types into the running window with real X input and checks every interaction against the engine's state. Linux only (X11, or WSLg's X server), Python 3 standard library only (`libX11` and `libXtst` through `ctypes`, plus `xwininfo` and `xprop`); it never builds.

```bash
npm run build --prefix crates/om-ui-tauri/web && cargo build -p openmixer
python3 tools/ui-drive.py                 # the whole suite, about 2.5 minutes
python3 tools/ui-drive.py --only knobs    # one group: buttons, knobs, faders, tempo, hotcues, loops,
                                          # overview, lanes, wheel, keys, disabled
python3 tools/ui-drive.py --verbose       # also the values read during slow drags
```

- It starts `OPENMIXER_BIN` (default `target/debug/openmixer`) with `--ui=tauri --mock-device --ui-drive-out=<temp>/drive.json`, `WAYLAND_DISPLAY=` and its own preferences file, first with `--demo-library` (it waits until both decks report a length and a beat grid), then with no demo flag for the disabled checks. It refuses to start while another `openmixer` runs, and stops the app it started by pid, always.
- **Where things are.** Every control carries its key in `data-control` (`deck0.play`, `deck1.hotcue3`, `deck1.loop.4`, `ch1.eq.low`, `mixer.crossfader`, a fader's `<key>.thumb`, `deck0.overview`, `deck0.lane`). `lib/drive.ts` measures them once the first snapshot has arrived, the fonts have loaded and two frames have painted, and again 250 ms after a resize; nothing runs per frame. The shell's `ui_layout` refuses a map with a missing or extra field, a number that is not finite, a negative size or an empty key, and writes `{ devicePixelRatio, viewport: { width, height }, controls: { key: { x, y, width, height } }, specs }`, rectangles in CSS px from the content area's top left and `specs` the `controls` command's specs, so the script takes ranges, defaults, detents, snap widths and laws from the shell. The window's screen origin comes from `xwininfo -root -tree` (the window whose `_NET_WM_PID` is the app's).
- **What happened.** `PATH.state` is `{ built, decks: [{ loaded, playing, sync, looping, position_frames, length_frames, file_sample_rate, rate, loop_start, loop_end, hotcues, main_cue, bpm }], channels: [{ fader, trim, filter, eq }], crossfader, master_gain }`, `bpm` the deck's beat grid tempo (null without a grid), written through a temporary file and a rename.
- **What it checks**, one line each (`PASS|FAIL  name  expected  actual`), then `SUMMARY  passed/total`; exit code 1 when a check failed or the run aborted, 2 when it did not start:

  | Group | Checks |
  |---|---|
  | buttons | Play starts and stops each deck; Sync on and off; Cue on a playing deck with no main cue stops it at frame 0; Cue on a stopped deck sets the main cue at the playhead, and Cue while playing returns to it and pauses |
  | knobs | All eleven knobs: double-click restores the default; 80 px up turns half the travel and 80 px down turns it back (within 5% of travel); with Shift held at the press the same 80 px turns a twentieth (a tenth as far); a slow drag across the detent reads only the detent inside the snap width, with Shift it reads values off it (trim, EQ and filter; the master has no pull) |
  | faders | Both channel faders and the crossfader: a click at 25%, 50% and 100% of the track gives the law's value there (the channel faders' taper from `specs`), within 1.5 px; a drag follows mid-drag and at the release; the value holds for 500 ms after the release; double-click restores the default |
  | tempo | Dragging up raises the rate inside 0.92 to 1.08; double-click does not reset it |
  | hotcues | On an empty pad 3 a click sets the cue at the playhead; a second click jumps to it; Shift-click clears it |
  | loops | Loop 4 while playing loops four beats of the grid (within 1%); a click on the lit size ends it |
  | overview | A click at 50% seeks to half the track (within 1%); a drag follows |
  | lanes | 200 px left moves twice the time of a 100 px left drag (within 5%) and holds for 1 s |
  | wheel | One notch up steps to a narrower level (at least half the default span); one down widens back to the default |
  | keys | A knob and a fader: Arrow, Shift+Arrow, Home, End, Delete; a lane (tabbed to from its overview): Arrow (one beat), Shift+Arrow (four), Home, End, `+`, `-`, `0` (zoom one level in/out and reset); Space on Play and on a lit loop; Delete on a set pad |
  | disabled | With empty decks, clicks on Play, Cue, a pad and a loop change nothing and the app keeps running |

- **Safety.** Before every press it checks that the pointer is where it was sent and that the app's window is under it (an override-redirect window such as a drag-and-drop icon counts as foreign), and aborts otherwise. Every button and key it pressed is released in a `finally` block. If another input moves the pointer during a group (a hand on the mouse), that group fails as interrupted and the run goes on.
- **Limits.** It moves the real pointer and types on `DISPLAY`. Under WSLg the window manager gives an X window the keyboard focus only while its Windows twin is the active Windows window and takes back a focus a client sets, so the script sets the focus in the same request batch as each key's events; a key that changed nothing is sent once more (a button's Space acts on its release, which can come after the page lost the focus again), and the summary counts those resends. Tooltips and visual state (thumb place, lit buttons, rings) are not read: it checks the engine, and a thumb that jumps back would show as a value that moves after the release. It drives one window size (1600 × 780 at the scale the display gives; the window opens at 1600 × 960, so resize it before running); it is not run in CI (no display there).

## Measuring

```bash
tools/ui-bench.sh tauri <seconds> [extra openmixer args...]
tools/ui-bench.sh tauri 20 --demo-library --ui-fps-cap=60
tools/ui-bench.sh --self-test
```

Linux only; it never builds. It starts `OPENMIXER_BIN` (default `target/debug/openmixer`) with `WAYLAND_DISPLAY=` and `--mock-device` plus the extra arguments (`tauri` adds `--ui=tauri --ui-bench=<seconds>`), waits 5 s, then samples user and system CPU time and resident memory over the app and all its descendants (the WebKit helpers) once a second for `<seconds>`, and stops the app by pid on exit. It prints one line of JSON:

| Field | Meaning |
|---|---|
| `ui`, `seconds` | The window and the requested length |
| `sampledSeconds` | Wall time between the first and last sample |
| `cpuPercentOneCore` | CPU time over that wall time, in percent of one core, summed over the process tree |
| `rssMb` | Resident memory of the tree at the last sample, MB |
| `processes` | Processes in the tree at the last sample |
| `benchSeconds`, `fpsCap` | The app's own report (tauri only, merged in from here down) |
| `viewport` | CSS width, CSS height, device pixel ratio |
| `frameMs` | Interval between drawn lane frames: `n`, `mean`, `p50`, `p95`, `p99`, `max` (nearest-rank), ms |
| `workMs` | Work per drawn frame (every frame task), same statistics, ms |
| `fps` | 1000 / mean frame interval; null with no frames |
| `framesOver2xRefresh` | Intervals above twice the median interval |
| `decksPlaying` | Decks playing when the recording ended |

The frame figures count drawn animation callbacks, not presented frames. The only runs so far were checks of this tooling on WSL software rendering; they are not a hardware comparison. Measuring the ADR's targets needs a machine with a working GPU path, a GPUI baseline (built from `117ea60`, the last commit with it) and a real track (ADR 0009, Targets carried into the migration).

## Tests

| Command | Runs |
|---|---|
| `nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p om-ui-bridge` | Packet layout and golden file, peaks, control keys, specs (law, ticks, snap, readout), knob captions and dispatch, theme CSS; `tests/meter_table.rs` checks `fixtures/ui-bridge/meter-table.txt` against `om_ui::meter::MeterScale`, `tests/fader_law_table.rs` checks `fixtures/ui-bridge/fader-law.txt` against the specs and `om_ui::fader_law::FaderLaw`, `tests/knob_text_table.rs` checks `fixtures/ui-bridge/knob-text.txt` against `caption_text` and the specs' readouts |
| `nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p om-ui-tauri` | Stream, pacer, stream slot, control loop, deck changes, deck info, controls, strip ink, bench report, smoke verdict, the drive layout map and state file, OS media-key mapping and the now-playing channel with a fake backend, and the notification transition rules with a fake backend; headless |
| `nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p openmixer` | The flag parsing in `gui_tauri.rs` (with the banner rule and the frame counter flag), and `tests/tauri_window.rs`: window smoke, stream smoke with the demo library, the control round trip and the refusal without `--mock-device`. Needs a display (WSLg, or `xvfb-run -a`) and a built `web/dist` |
| `npm test` in `crates/om-ui-tauri/web` | Vitest over `src/**/*.test.ts`: packet decode and interpolation against the golden packet, the meter table, the fader law table, the knob text table, IPC, bench, the frame counter, controls (law, snap, fine drag, a drag that is no click), keys, names and spoken knob values, overview, pads, theme, lanes (scrub, lane keys, zoom plans and fallback, section geometry and overlay cache/bindings), the drive layout map |
| `python3 tools/ui-drive.py` | Real pointer and key input into a built window, checked against the engine (see Driving the window); needs a display, not run in CI |
| `npm run check` | `svelte-check` with warnings as errors |
| `tools/ui-bench.sh --self-test` | The bench script's arithmetic on a fake `/proc` |

CI runs the front-end steps in the `web` job of `.github/workflows/rust.yml` on every pull request, and the `gui-tauri` window tests in the `window` job of `.github/workflows/pre-release.yml` (Linux, under Xvfb) on a `v*` tag or by hand; see [build.md](../guidelines/build.md#tauri-window-web-front-end).

## Sampler and stems

The sampler and the deck stems port GPUI's views over the same headless models: `om_ui::sampler_binding::SamplerBinding` with the `SampleBank`, and one `om_ui::stem_binding::StemBinding` per deck. `om-ui-tauri/src/instruments.rs` holds their wire forms and the control thread's step; the Tauri commands write through the bindings and never touch the audio thread.

- The binary opens the bank after the device starts (`AppComposition::attach_samples`) and hands it to `om_ui_tauri::run`; the control timer already pumps its decodes. The stems host comes from `attach_stems_for`, which puts the cache beside the library file the control thread opens, and goes into `DeckLibrary::stems`. A demo or a check keeps its bank, library and stems in the scratch folder, never the user's.
- The control thread runs the queued `Load stems`, `Stems off` and `Prepare` actions (they need the library services, which stay on it), then compares the sampler and each deck's stems with what it last sent and emits an event for each that changed (at most 30 Hz).
- `--demo-scene=sampler` opens the drawer; `--demo-scene=stems` (with the mock separator, implied) separates deck A's track, loads its stems and opens deck A's Stems tab. `--demo-library --mock-stems` leaves the stems to the Prepare and Load stems buttons.
- The Stems settings page holds the model download behind its licence, the cache cap and the Auto-prepare switch (the hub's `on_analysed` hook separates each newly analysed track while it is on). Auto-load applies from the next start. Its Live stems section shows the state line and offers Split stems while playing, Processor, Quality, memory in use and Test speed again ([stems.md](stems.md)).
- The library browser's Split stems button prepares the selected rows (Cancel stems appears while jobs run); the deck's Prepare does the same for the loaded track. Not yet: auto-load without a restart. The pads are already in `om_ui::settings::midi::learnable_targets`, so they appear in MIDI learn on the MIDI page.

## System notifications

A recording that stops, a stem queue that empties and a live broadcast that drops or fails send one desktop notification through `notify-rust` 4.19 (`om-ui-tauri/src/notifications.rs`): "Recording saved" with the file path, or with the part count and folder for a split recording (or "Recording stopped" with the writer's error), and "Stems ready" / "Stem preparation failed" / "Stem preparation finished" with the ready and failed counts. A broadcast sends "Broadcast connection lost" when it starts reconnecting and "Broadcast failed" with the reason when it gives up. Cancelled-only stem batches and stopping an idle recorder send nothing.

- **Transitions only.** The control thread's `FinishedWatcher` remembers whether the recorder was running and whether stem jobs were in flight; a notice fires on the running-to-idle edge (or when jobs finished between two ticks), never at startup or on an empty queue, and never twice for one transition. `StemQueue::take_finished` reports each finished job once while keeping its Ready/Failed label.
- **Fast writer failures.** A failure that happens before a tick sees `recording == true` is still announced from the recorder's persistent Error state, once per failure. A normal start-and-stop entirely between two ticks leaves the recorder Idle and is not announced (the normal UI takes two separate actions; only a sub-33 ms programmatic start/stop can hit that edge).
- **Off-thread and fail-soft.** Notices go over a bounded channel (`try_send`, never blocking the control loop) to the `om-ui-notify` worker, which makes the OS call. With no session bus or notification daemon the worker logs one warning and the app keeps running. `--smoke`, `--ui-bench`, `--ui-drive-out` and demo runs turn notifications off (the same policy as media keys).
- **Tests.** Transition edges including a between-ticks failure and split wording, the bounded worker with a fake backend, `StemQueue::take_finished`, a control-loop recording stop, and a gated stem job finishing through the control loop to the worker are tested headless. Real desktop notifications on Linux, Windows and macOS remain on the hardware checklist (#263/#323).

## FX strip

The top bar's **FX** button opens a strip with one panel per rack: channel A under deck A, the master under the mixer, channel B under deck B, mirrored (four channels: `C A M B D`, scrolling sideways when they do not fit). A panel has the unit picker, On, the wet/dry mix, a knob per parameter of the selected effect and the unit's tempo. Every unit in the picker carries a lamp that is lit while it runs, and the FX button counts the running units also while the strip is closed. A rack opens on its first running unit.

- **Controls.** `om_ui_bridge::fx_controls` adds a spec for every unit's switch, mix and parameters to the `controls` map, built from the effect's `ParamSpec`s through `om_ui::widgets::fx_panel::FxPanel`; the key is the canonical id (`fx.ch0.fx0.mix`). A front end never lists effects or parameters, so any effect in a rack gets its controls. Writes go through `control`, as every other control's.
- **State.** `om_ui_bridge::fx_racks` reads the racks' atomics on the control thread's tick (30 Hz) and `om-ui-tauri/src/fx.rs` emits `fx-state` for each rack that changed, so a move from MIDI, a mapping or automix turns the knob. This is an event and not part of the snapshot packet because a rack's units and parameters vary with its effects, while the packet has fixed-size records, and an untouched rack then sends nothing. The strip takes an event's values on the next snapshot, since a knob counts snapshots to end its hold after a drag.
- **Placement.** The strip is a grid row between the decks and the library, which gives up the height; it covers no waveform, playhead or transport. The sampler drawer lies over the waveform row instead, so both can be open at once; in the opening window it covers both waveforms. In the opening window (960 px high) the decks do not move when the strip opens; at 780 px it takes the library's whole height, so close it to browse.
- `--demo-scene=fx` opens the strip with channel A's echo running.

## Media keys and now-playing

`souvlaki` 0.9.3 exposes the deck through the OS media controls: MPRIS on Linux, the system media transport controls on Windows, the remote command centre on macOS. Play, pause, stop and toggle act on the lead deck (the sync leader, else the first playing deck, else the last lead deck while loaded, else the first loaded deck, else deck A); Play and PlayPause do nothing on an unloaded target deck, and Pause then Play resumes the same lead deck. The desktop widget shows the lead deck's title and artist and whether it plays.

- **Control thread.** `media_keys.rs` splits the session into channels. The OS callback only queues a `MediaCommand`; the control thread drains the queue at 30 Hz and writes `deck.<n>.play` through `om_ui_bridge::dispatch_control`, the same validated path as the front end's `control` command. It publishes the lead deck's title, artist and play state only when they change.
- **Worker thread.** The backend (`MediaControls::new` and `attach`) runs on `om-ui-media`, spawned by the Tauri setup hook once the main window exists, so a slow or absent desktop service never blocks startup or the control loop. The worker applies only the latest queued now-playing state.
- **Fail-soft.** With no session bus (containers, Xvfb, a bare window manager) or an existing `org.mpris.MediaPlayer2.openmixer` owner, the Linux worker probes `zbus` before attaching, logs `media keys are off` and returns. A bus loss or name race after that probe can still panic inside `souvlaki` 0.9.3's detached zbus service thread (upstream `unwrap`); the app survives and reconnects (next point), but the panic message may appear on stderr. `--smoke`, `--ui-bench` and `--ui-drive-out` turn the feature off. The worker is detached (not joined): it exits when its request channel closes, so a stuck desktop service cannot hang the app.
- **Reconnect (Linux).** `souvlaki` never replaces a lost D-Bus connection, and one malformed message can cut zbus 5 off while it keeps its name (RUSTSEC-2026-0724). Every 5 seconds the worker pings its own MPRIS service from a separate connection; without an answer it detaches, attaches again and shows the current track. The first failure in a streak is logged as a warning. Test it with `dbus-run-session -- cargo test -p om-ui-tauri --lib media_keys -- --ignored`.
- **Retry.** A failed OS publish sends the state back to the control loop, which clears its dedupe entry and retries on the next tick; the worker logs the first failure in a streak. This covers transient failures while the desktop service remains reachable.
- **Limitation.** `souvlaki` advertises next, previous and seek controls and offers no API to hide them, so desktops may still draw those buttons; the app ignores their events (next/previous would load tracks unasked, seeking is the platter's job).
- **Windows metadata.** Empty title and artist are sent as `Some("")` on Windows so the previous track is cleared from SMTC; other platforms omit empty fields.
- **Tests.** Event mapping, channel dedupe and failure retry, worker coalescing with a fake backend, Windows empty-metadata clearing, lead-deck choice (including Pause then Play on deck B), loaded-deck guarding and control-loop routing/now-playing updates are tested headless. Real MPRIS, SMTC and MediaPlayer command centre behaviour still needs the hardware checklist (#263).

## Leaving, failures and small windows

- **Closing** the main window while a deck plays, a recording runs or the broadcast is on asks first (**Quit** or **Keep playing**). SIGTERM, SIGINT and console-close signals ask nothing: they exit through the normal shutdown.
- **Settings is modal:** the mixer behind it is `inert` and takes no keys; closing returns the focus to what had it. A refused edit redraws the page's controls from the stored values (`lib/settings/refusals.svelte.ts`).
- **Unsaved settings:** a failed save is shown until a later one succeeds; a stored file that could not be read is named in the start banner.
- **Short windows** (under 900 px high): the header, deck and waveform rows give up height so the library keeps its search row and tracks (`tauri_layout_fits_the_minimum_window`).
- **Deck modes and tempo:** Key Lock, Snap (quantize), Slip, Reverse and Lead sit under the loop row, with Reloop at its start. The − / + buttons under the tempo fader nudge while held. The tempo fader drags from where it is (Shift for a tenth) and an arrow key moves it 0.05%.
- **No WebGL2 or a lost context:** the lane area says so; when the context returns the lanes are rebuilt and the peaks uploaded again.

## Known gaps and next steps

See [ADR 0009](../adr/0009-web-front-end-tauri-trial.md#known-gaps-of-the-slice) for the slice's known gaps and the steps that follow it.
