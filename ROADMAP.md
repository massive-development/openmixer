# OpenMixer DJ Roadmap

This document outlines the plan for OpenMixer DJ. What the product has to be is in `docs/PRODUCT.md`; task-level status is in `openmixer-workbench/TODO.md` and `openmixer-workbench/docs/PROGRESS.md`.

## Tracks

Work runs in parallel tracks, each measured against the product bar. No track waits for another to finish, and Experience is not gated on the engine.

| Track | Outcome a DJ notices | Where it lives today |
|-------|----------------------|----------------------|
| Experience | The screen looks like a product and reads at a glance: deck-coloured waveforms (the Low-Band Rule) with bar numbers and cues, rotary EQ, large labelled pads, a library with artwork and compatibility cues | `openmixer-workbench/TODO.md` "Experience track" |
| Performance | No dropouts over a long set; honest latency; low CPU with four decks and stems | Waves 2 and 9, soak gates |
| Hardware | A controller works when plugged in | Wave 6 |
| Intelligence | Stems, Automix and the sampler save time and sound right | Wave 7 |
| Pro surface | Recording, broadcast, DVS, video | Wave 8 |
| Release | Installable, legal, documented | Wave 9 |

## Waves

The nine implementation waves below are stable identifiers for the tasks in `openmixer-workbench/TODO.md` and `openmixer-workbench/docs/PROGRESS.md`. They are not an order of work.

| Wave | Area | Focus |
|------|-------|-------|
| 1 | Foundation | Repo setup, legal rulebook, Rust workspace, CI, test harness |
| 2 | Audio Engine | Device layer, decks, mixer, MIDI input, debug panel, then time-stretch, sync, FX, performance gate |
| 3 | Analysis | BPM/key detection, waveforms, structure features, stem separation |
| 4 | Library | Database, metadata import, search, track loading |
| 5 | UI | Design tokens, deck widgets, mixer, library browser |
| 6 | Hardware | Controller maps, HID, mapping editor (basic MIDI + trace harness land in Wave 2) |
| 7 | Intelligence | Stem mixing, live (real-time) stems, Automix, sampler |
| 8 | Pro Surface | Recording, broadcast, DVS, video |
| 9 | Release | Legal audit, packaging, docs, v1.0.0 |

## Key Decisions

1. **Clean-room originality** - Features are lawfully copied, expression is not
2. **Depth where DJs spend their time** - waveform, library, mixing and reliability come before breadth; extras do not wait on the engine, and the interface does not wait on extras (ADR 0005)
3. **Precomputed stems stay the quality path; live stems run beside them** - Offline separation and its cache remain the high-quality path. Real-time ("live") separation runs beside it (ADR 0010, accepted 2026-12-04): on by default at track load with a setting to turn it off, CPU only first, openly licensed models downloaded, not bundled. The CPU cost and memory were measured on a desktop CPU (T8, Todo 70); a start-up benchmark and a memory rule decide per computer
4. **Pure AGPLv3** - No contributor CLA required
5. **Unsigned releases** - Signing is a pre-release decision
6. **Audible vertical slice first** - mixer, MIDI and a minimal debug panel come before time-stretch, FX and heavy dependencies so sound can be tested early
7. **Rust with a Tauri window** - The application is written in Rust (1.95). The interface was GPUI (ADR 0004); the GPUI window was removed on 2026-11-21 and the Tauri window is the only one. ADR 0009 (accepted 2026-11-16) moves the interface to a web front end (Tauri v2 with Svelte); the Tauri window is the default and shipping window
8. **Experience is a deliverable** - what a DJ sees is verified by looking at it, with real music where relevant, not by logic tests alone (`docs/PRODUCT.md`, ADR 0005)
9. **Linux, Windows and macOS** - Linux is the main development and test platform, and CI builds and tests the Rust workspace on Linux only (`ubuntu-24.04`). The packaging workflow builds installers for Linux, Windows and macOS; Windows and macOS have not been hand-verified

## Milestones

- **Wave 1 complete**: Rust workspace scaffold, CI matrix and legal framework in place
- **Wave 2 complete**: Audio engine functional with headless soak gate
- **Wave 3 complete**: All analysis pipelines working
- **Wave 4 complete**: Full library functionality
- **Wave 5 complete**: Complete UI with UI-driven 10-minute mix gate
- **Wave 6 complete**: Controller support operational
- **Wave 7 complete**: Intelligence features (stems, Automix)
- **Wave 8 complete**: Pro features
- **Wave 9 complete**: Release-ready v1.0.0

## Current Phases

1. **Engine, analysis, library, MIDI, plugins** - done on Linux, verified headlessly. Open: listening to the real htdemucs model on the ONNX backend (Todo 19; the backend and its toy-model test are built, the export matches Demucs on a reference segment, and the `onnx` CI job is green). The FFmpeg decode fallback (Todo 8b, optional `ffmpeg` feature) covers the sampler, decks, stems and analysis.
2. **UI** - partial: the Machined Faceplate redesign (ADR 0008; plan `openmixer-workbench/docs/superpowers/plans/2026-11-05-ui-faceplate-redesign.md`) is built through Phase 6 and checked on offscreen captures in three themes and both densities, then on the GPUI window, since removed. `docs/screenshots/` now holds captures of the Tauri window on a virtual display (2026-12-25; `docs/screenshots/REVIEW.md`). Open: a live window on a real display, real music, frame times, the owner decisions in `openmixer-workbench/docs/design/faceplate-decisions.md`, the D7 features (Full/Controller, Compatible with A, vs A, Delta BPM) as their own items, and listening checks; stem pads are not checked by ear. The web front end (ADR 0009, accepted 2026-11-16): the Tauri v2 window is the only window now (`docs/features/tauri-trial.md`); the library browser with cover art, offline and live stems, sampler, Automix, recording, live broadcast with an On-air header button, DVS turntable control, video mixing with a preview and an output window, the FX strip, the loudness meter and latency readout, sync modes (beat, bar, phrase and tempo, with one-step phrase alignment), Engine DJ import, media keys, system notifications and the settings pages (Audio, Appearance, Library, Sync, Automix, Recording, Broadcast, Connector, Discord, Lighting, Timecode, Laser, DMX, OSC, Turntables, Video, MIDI, Mapping, Plugins, Stems) are ported.
3. **Hardware** - MIDI input and mapping and the USB HID layer (user-written report maps, no hardware tried) are done; maps for named controllers are open; the mapping editor (Todo 36) is done at logic and view level, not verified with hardware.
4. **Platform refresh** (issues #218 to #229, #241, #250) - done and tested headless: the UI stack of the time (GPUI, since removed), Rust 1.95, `midir`, `rubato`, `ebur128` loudness metering, media keys and desktop integration, SQLite tuning, bounds-check work. Open: CLAP hosting (#225; first-run prompt, state, latency readout and delay compensation built, nothing third-party run by a person), real-time priority on Linux (#244, on by default, unconfirmed on a device), the EBU 3341/3342 reference files, and the real-hardware pass in `docs/testing/hardware-checklist.md`.
5. **Priority list** - the prioritised list in `openmixer-workbench/TODO.md` (blockers, verification debt, smaller gaps) to work through before the remaining waves.
6. **Remaining waves** - Wave 7 (stems, Automix, sampler): partial; stem playback, the 8-pad sampler and Automix are in, not heard (mock device only). Live stems (ADR 0010, Todos 52 to 59 and 70): built at logic level and wired into the app (T1 to T7): the segment core, window and reader, decoder integration, the live worker, benchmark and tiers, the compute device with a CPU fallback, and the app wiring (states and reasons, preferences, load order, `--mock-stems`); measured with the real model on the 7900X (T8, memory in Todo 70). The Tauri window has the switch, status and processor choice on the Stems settings page and a live chip on each deck's Stems tab. Not heard; CPU only in the default build, with an opt-in Linux `ep-cuda` CUDA provider (#436, unverified on GPU hardware). Wave 8 (recording, broadcast, DVS, video): partial; mix recording is in, not heard; DVS with OpenMixer's own timecode is wired into the app and tested with synthetic signals only, with no turntable or interface; live broadcast (Ogg Opus to Icecast) is wired into the app and tested against a loopback mock only, not against a real server; video mixing (PNG or ffmpeg clips on decks A to D, with a preview in Settings and an output window for a second display, #417) is wired into the app and tested with PNG clips and a virtual display, with no real ffmpeg run and no output-window check on real display hardware. Wave 9 (release): not started.
7. **Windows and macOS verification** - packages are built in CI; on tag and dispatch runs the workflow first runs a first-start smoke check of the release binary. Still open: running and checking the installed packages and hand checks on both systems, WASAPI and CoreAudio runtime targets, window checks, device runs and the Rubber Band FFI build cost on both. Automated tests run on Linux only.
8. **Connector for external bots and streaming tools** (issue #261) - built, opt-in and off by default. OpenMixer hosts no bot service; an optional built-in Discord bot consumes the connector (below). The connector is a local loopback HTTP server with token auth: performance events over SSE (`/events`: `hello`, `deck`, `mix`, `broadcast`, `recording`), full state JSON (`/state`), the master output as an Ogg Opus stream (`/audio.ogg`) and the mixed video output as a multipart PNG stream (`/video.mjpg`, single frames on `/video.png`), with drop accounting and a client cap; Settings → Connector holds enable, address, token (display and rotate), client cap and live status. A reference consumer for a user-run Discord bot lives in `examples/discord-bot/`. Not yet tried with a real bot or a real service.
   - Licensing and service terms are the responsibility of the bot's operator or developer; `docs/features/connector.md` says so.
   - Built-in Discord bot (owner decision 2026-12-23, `docs/features/discord-bot.md`): the user's own bot application and token (OS keychain only), master audio into one voice channel with DAVE encryption, optional "now playing" messages, off by default behind a music-rights checkbox. Built, including Settings → Discord, and tested against local mocks; a run against real Discord is open.
   - The 2026-12-04 feature-brief triage lists a local control API (JSON-RPC over WebSocket, OSC out) as P3, depending on this design; the connector is read-only, so control commands remain a follow-up.
9. **Feature brief** (triaged 2026-12-04 in `openmixer-workbench/docs/TRIAGE-feature-brief.md`) - a clean-room list of functional ideas only, implemented from first principles under ADR 0001: no other product's code, names, presets, thresholds, layouts or artwork; importers use public or community format documentation only. Its P1 items are Todos 60 to 69 in `openmixer-workbench/TODO.md` (sync modes and phase lock, FX beat-phase lock, bar-aligned sections and a section classifier, vocal activity, Traktor, Serato, Engine and VirtualDJ importers, the Automix gap list); the sync modes and phrase lock, FX beat-phase lock, bar-aligned sections and section classifier, and the Traktor, VirtualDJ, Serato and Engine DJ importers are built. P2 and P3 items have no Todo numbers yet. Ableton Link waits on a licence ADR.
10. **Lighting and show output** ([`lighting` milestone](https://github.com/massive-development/openmixer/milestone/7)) - lights, visuals and show timecode that follow the mix.
    - Built, opt-in and off by default: WLED output ([docs](docs/features/lighting.md)) with WLED's own effects or OpenMixer-drawn pixels, on-request mDNS device search, `lighting.*` control ids and MIDI learn. Not yet tried on real WLED hardware.
    - Built, opt-in and off by default: MTC and LTC timecode ([docs](docs/features/timecode.md), not yet tried with a desk) and laser figures over IDN or Ether Dream, off by default (enabled on the Laser page and disarmed until armed; [docs](docs/features/laser.md), not tried on any hardware; not a safety system).
    - Built, opt-in and off by default: DMX over Art-Net and sACN ([docs](docs/features/dmx.md)) and OSC output ([docs](docs/features/osc.md)). Not yet tried on real nodes or visuals software.
    - Built, opt-in and off by default: Ableton Link output ([docs](docs/features/link.md)), sharing the heard deck's tempo and bar. Not yet tried with real show software.

## Current Status

**Status:** Works, verified headlessly on Linux: the audio engine, analysis, the library, MIDI (`midir`, mapping and feedback), loudness metering, in-process and C-ABI plugins (CLAP behind the `clap` feature: built and headless-tested, plugin windows unverified on a display), and the headless app on Linux. Partial: the UI (Wave 5) and stems (offline and live pipelines built; the real model is not listened to, and live stems run on CPU in the default build, with an opt-in Linux `ep-cuda` CUDA provider unverified on GPU hardware). The Tauri v2 window is the only window (default build; installers via `tools/package.sh`) and covers the decks screen, mixer, FX strip, meters, the library browser with cover art and DJ-library import (including Engine DJ), offline and live stems, sampler, the Automix bar, Record button and On-air broadcast control, loudness meter and latency readout, DVS turntable status, video preview and output window, media keys, system notifications and the settings pages (Audio with the headphone cue output, Appearance, Library, Sync, Automix, Recording, Broadcast, Connector, Discord, Lighting, Timecode, Laser, DMX, OSC, Turntables, Video, MIDI, Mapping, Plugins, Stems); the GPUI window was removed. A live window on a real display has not been checked. **Next:** the remaining `openmixer-workbench/TODO.md` items, hardware and listening checks, and the remaining wave work.

**Known gaps** are tracked in one issue: [Known gaps: unverified and deferred work](https://github.com/massive-development/openmixer/issues/283).

