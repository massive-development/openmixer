# OpenMixer DJ

OpenMixer DJ is a free, open-source DJ application for Linux, Windows and macOS. Linux is the main development and test platform; the packaging workflow builds installers for all three, but Windows and macOS have not been hand-verified. No packaged release is published yet: the only published release is the source-only `v0.1.0-alpha.1`, and packages arrive with `v0.1.0-alpha.2`. Website: [openmixer.dev](https://openmixer.dev).

OpenMixer DJ is not affiliated with [openmixer.org](https://openmixer.org), a live-sound mixing console, or with the OpenMixer routing mixer from Stanford's CCRMA.

![Main window, dark theme](docs/screenshots/main-dark.png)

| Daylight theme | Meters lit | Sampler | Stems |
|---|---|---|---|
| ![Main window, daylight](docs/screenshots/main-daylight.png) | ![Meters lit, dark](docs/screenshots/meters-lit-dark.png) | ![Sampler open, dark](docs/screenshots/sampler-open-dark.png) | ![Stems on deck A, dark](docs/screenshots/main-stems.png) |

## Goals

A program a working DJ would choose over what they use now: multi-deck mixing, effects, sync, BPM and key analysis, stem separation, Automix and controller support, with an interface that reads at a glance. The product bar is in [docs/PRODUCT.md](docs/PRODUCT.md).

OpenMixer is a clean-room implementation ([ADR 0001](docs/adr/0001-clean-room-doctrine.md)). Features and workflows are methods of operation and free to implement; names, logos, artwork, icons, manual text, sound packs, presets and pixel layouts of other DJ programs are not copied. No Mixxx code is used. AI model weights and manifests are not bundled: stem separation needs a separately exported htdemucs model, hosted by the user and described by `models/htdemucs.manifest.json` beside the library (`tools/export_htdemucs.py` builds the export and manifest), and the app downloads the weights only after the licence is accepted.

## Technology

Rust, with a [Tauri v2](https://tauri.app/) window and a Svelte front end ([ADR 0009](docs/adr/0009-web-front-end-tauri-trial.md)). The real-time engine never allocates, locks or makes syscalls on the audio thread. See [docs/crates.md](docs/crates.md) for what each crate owns.

## Building

Install Rust with [rustup](https://rustup.rs/); the toolchain is pinned in `rust-toolchain.toml`. The Tauri window's web front end needs Node 22.12 or newer on an even release (22, 24 or 26+, with npm). On Ubuntu or Debian:

```bash
sudo apt-get install build-essential cmake pkg-config libasound2-dev libclang-dev libdbus-1-dev libwebkit2gtk-4.1-dev
```

`build-essential` provides the C compiler and libm development files (`om-plugins` tests build the C ABI example plugin, and native crates compile C code).

On Windows and macOS, installers are built with `tools/package.sh`; see [docs/packaging.md](docs/packaging.md) and **Getting OpenMixer** in [docs/user-guide.md](docs/user-guide.md#getting-openmixer). Those platforms are not yet hand-verified.

```bash
git clone https://github.com/massive-development/openmixer.git
cd openmixer
(cd crates/om-ui-tauri/web && npm ci && npm run build)   # writes the front end to web/dist
cargo build
cargo test --workspace
cargo run -p openmixer -- --mock-device     # open the window without a sound card
```

The front end is embedded at compile time, so rebuild `web/dist` before the cargo build that should show a front-end change. Without it, `build.rs` writes a placeholder page and the window opens blank. `cargo test --workspace` includes the Tauri window tests, which need a display (for example `xvfb-run -a cargo test -p openmixer`); lint gates, soak and UI tests, benchmarks, optional features (`clap`, `onnx`, `ffmpeg`, `gui-tauri`), environment variables, headless commands and the Tauri window are covered in [docs/guidelines/build.md](docs/guidelines/build.md). Build problems, including WSL, are in [docs/troubleshooting.md](docs/troubleshooting.md).

## Project layout

```
crates/
├── om-core/       Typed control surface (ParamId, Command), engine snapshot, routing; no I/O
├── om-dsp/        Filters, EQ, meters and crossfader curves
├── om-engine/     Audio-thread engine: decks, mixer, FX, sync, loops, sampler, recorder, loudness
├── om-broadcast/  Live broadcast: master tap, Ogg Opus, Icecast source client
├── om-connector/  Opt-in local connector for user-run bots: loopback server, token auth, SSE events, master audio and video streams
├── om-discord/    Discord bot protocol client for the optional built-in bot: REST, gateway, voice with end-to-end encryption
├── om-lighting/   Optional lighting outputs: WLED (spectrum, sound-sync, DDP, pixels) and DMX over Art-Net and sACN
├── om-timecode/   MIDI and linear timecode, lead-deck selection
├── om-laser/      Ether Dream and IDN laser output with a software safety gate
├── om-dvs/        Digital vinyl system: OpenMixer timecode, calibration, deck control
├── om-video/      Video mixing that follows the decks and crossfader
├── om-audio/      Device layer over cpal, a headless mock device, the output router
├── om-stretch/    Rubber Band key-lock time-stretch (FFI)
├── om-analysis/   BPM, key, waveform, structure and vocal-activity analysis with a SQLite cache
├── om-library/    Track library, metadata ingest, iTunes, Rekordbox, Traktor, VirtualDJ, Serato and Engine DJ import, search
├── om-automix/    Automix planner, controller and queue
├── om-controllers/ MIDI/HID controller maps, learn and feedback
├── om-stems/      Stem separation pipeline and verified model downloads
├── om-plugins/    Plugin API, C-ABI loading and CLAP hosting
├── om-ui/         UI logic without a window: themes, preferences, view models
├── om-ui-bridge/  Wire formats for the web front end
├── om-ui-tauri/   Tauri v2 window and Svelte front end (the only window)
├── om-testing/    Shared test helpers
└── openmixer/     Binary and composition root
examples/          Example plugins (in-process, C-ABI, CLAP)
fixtures/          Small test inputs
resources/         Controller maps, fonts and built-in themes
tools/             Packaging, UI drive and benchmark scripts
```

## Status

Pre-release. On Linux the audio engine, analysis, library, MIDI mapping, plugins and the Tauri window work and are tested headlessly. The Tauri window is the only window and covers the decks, mixer with headphone cue controls, FX strip, sync modes, library with cover art and DJ-library import (iTunes, Rekordbox, Traktor, VirtualDJ, Serato and Engine DJ), offline and live stems, sampler, Automix, recording, live broadcast to Icecast (not yet tried against a real server), an optional built-in Discord bot under your own bot token (not yet tried against real Discord), optional WLED lighting that follows the master mix, off by default (not yet tried on real WLED hardware), optional DMX (Art-Net, sACN) and OSC outputs, off by default (not yet tried on real nodes or visuals software), MTC and LTC timecode that follows the playing deck (not yet tried with a desk), optional laser figures over IDN or Ether Dream, off by default (enabled on its settings page and disarmed until armed; not tried on any hardware; not a safety system), an opt-in local connector for user-run bots and tools (loopback server, token auth, performance events, master audio stream, mixed video stream; issue #261, not yet tried with a real bot), timecode vinyl control with OpenMixer's own timecode (not yet tried with a turntable), USB HID controller input and LEDs from user-written report maps (not yet tried on any hardware), video clips mixed with decks A to D, with a preview and an output window for a second display (not yet tried on real display hardware), loudness meter and latency readout, media keys, system notifications and the settings pages. A live window on a real display and listening checks are still open, and nothing has yet been confirmed on real hardware or by ear. Built-in themes: Midnight (default), Daylight and Harbour.

What is planned is in [ROADMAP.md](ROADMAP.md). Work that is built but not yet verified is tracked in the [open issues](https://github.com/massive-development/openmixer/issues), and [docs/testing/hardware-checklist.md](docs/testing/hardware-checklist.md) lists what to check on a real device. Current limits include desktop media controls advertising next, previous and seek buttons that the app ignores, plugin windows unverified on a display, and live stems running on CPU in the default build (the opt-in Linux `ep-cuda` build adds CUDA, not yet run on GPU hardware) and without a listening check.

Not planned: Spotify integration (its terms prohibit DJ mixing) and mobile apps. Real-time ("live") stem separation is built and wired into the Tauri window ([ADR 0010](docs/adr/0010-real-time-stems.md), accepted; on by default when an `onnx` build and downloaded model are available; not listened to yet); stems computed ahead of time stay the high-quality path.

## Documentation

| Document | Contents |
|---|---|
| [docs/PRODUCT.md](docs/PRODUCT.md) | The product bar every area is measured against |
| [ROADMAP.md](ROADMAP.md) | Tracks, milestones and key decisions |
| [docs/adr/](docs/adr/INDEX.md) | Architecture decision records |
| [docs/DESIGN_PATTERNS.md](docs/DESIGN_PATTERNS.md) | Design patterns in use and when to reuse them |
| [docs/releasing.md](docs/releasing.md) | Release procedure: versions, pre-tag checks, install checks, signing, legal gate |
| [CONTRIBUTING.md](CONTRIBUTING.md) | How to contribute |
| [SECURITY.md](SECURITY.md) | Reporting a vulnerability |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Bugs and feature requests go in [issues](https://github.com/massive-development/openmixer/issues/new/choose); security reports go through [SECURITY.md](SECURITY.md). For anything else, write to contact@openmixer.dev.

## License

GNU Affero General Public License v3.0. See [LICENSE](LICENSE).
