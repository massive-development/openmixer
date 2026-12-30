# Build, test and constrained-machine instructions

## Dependencies

- **Rust toolchain:** install with `rustup`. The version is pinned in `rust-toolchain.toml` and selected automatically.
- **Linux audio:** `cpal` needs ALSA development headers and `pkg-config`:

```bash
sudo apt-get install build-essential cmake libasound2-dev pkg-config libclang-dev libdbus-1-dev
```

`build-essential` supplies the C compiler and libc/libm development files used by native dependencies and by the `om-plugins` C example plugin tests. `libclang-dev` is for bindgen (Rubber Band, Ableton Link). `cmake` builds Ableton Link, on Windows and macOS too. The window needs `libwebkit2gtk-4.1-dev`. `libdbus-1-dev` is for the default `realtime-dbus` feature; `--no-default-features` builds without it.

- **WebKitGTK:** `om-ui-tauri` (the Tauri window, the web front end of ADR 0009) is a workspace member, so every workspace build on Linux needs `libwebkit2gtk-4.1-dev`; see "Tauri window (web front end)" below.
- **Cargo tools (for the lint and licence gates):** `cargo-deny` (CI installs it with `taiki-e/install-action`).
- Crates added in the platform refresh: see [docs/dependencies.md](../dependencies.md).

## Build Commands

```bash
# Build the whole workspace
cargo build --workspace

# Release build
cargo build --release --workspace

# Run tests
cargo test --workspace

# Engine soak: 30 s paced mix and four-deck file-stem soaks (in cargo test --workspace);
# live-stem soaks (30 s + 10-minute four-deck gate): --ignored, 10 min wall time
cargo test -p om-audio --test soak
cargo test -p om-audio --test soak -- --ignored --nocapture

# Format, lint and licence gates (run all before opening a PR)
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo deny check

# Startup smoke check
cargo run -p openmixer -- --headless --smoke

# Benchmarks (divan)
cargo bench -p om-engine
cargo bench -p om-analysis

# Optional features: CLAP hosting, real stem separation, ffmpeg decode fallback
cargo build -p openmixer --features clap
# ONNX Runtime is loaded at run time: stage the pinned CPU build first (or set OPENMIXER_ORT_DYLIB)
node tools/package/fetch-ort.mjs --triple "$(rustc -vV | sed -n 's/^host: //p')" --stage target/onnxruntime/local
OPENMIXER_ORT_DYLIB="$PWD/target/onnxruntime/local/libonnxruntime.so.1" cargo test -p om-stems --features onnx
cargo test -p om-engine -p om-analysis --features om-engine/ffmpeg,om-analysis/ffmpeg
```

Sanitizer and Miri runs for concurrent code are planned; the current real-time check is `assert_no_alloc` in tests.

## Running and checking

```bash
cargo run -p openmixer -- --mock-device        # the window on a silent mock device; use --release to judge smoothness
cargo run -p openmixer -- --headless --smoke   # startup check, no window
cargo test -p openmixer --no-default-features  # headless binary, no window libraries

# UI gate: scripted DJ over the composition on a paced mock device, no display (8 s; 10-minute run is --ignored)
cargo test -p openmixer --test ui_gate
cargo test -p openmixer --test ui_gate -- --ignored --nocapture

# Memory leaks (requires valgrind; headless)
valgrind --leak-check=full ./target/debug/openmixer --headless --smoke
```

Cargo features of the `openmixer` binary. Off by default: `clap` (CLAP plugin hosting, ADR 0007), `onnx` (real stem separation through ONNX Runtime, loaded dynamically at run time from beside the program or `OPENMIXER_ORT_DYLIB`; final-release installers enable it, alpha packages do not), `ep-cuda` (`onnx` plus CUDA on Linux, see [stems](../features/stems.md)), `ffmpeg` (decode fallback). On by default: `gui-tauri` (the Tauri window) and `realtime-dbus` (real-time priority for the audio callback on Linux). `--no-default-features` turns both off and leaves the headless binary.

Environment variables: `OPENMIXER_PREFS` (preferences file), `OPENMIXER_LIBRARY_DB` (library database), `OPENMIXER_THEME` (theme id), `OPENMIXER_MOCK_STEMS` (mock stem separator), `OPENMIXER_ORT_DYLIB` (ONNX Runtime library path; `ORT_DYLIB_PATH` is the fallback), `OPENMIXER_DEMO_TRACK` (a real file for `--demo-scene=track`), `OPENMIXER_BENCH_OUT` (the `--ui-bench` report file) and `OPENMIXER_FFMPEG` (the `ffmpeg` executable).

Stems and logging (debugging; each overrides a setting for the session only):

- `OPENMIXER_STEMS_DEVICE`: the compute device for stem separation, one of `auto`, `cpu`, `cuda`, `rocm`, `coreml`, `directml` (case-insensitive). It wins over the `stems.device` preference. No GPU provider is built in by default; in the default build only `auto` and `cpu` are available and any other choice falls back to CPU with one log line. A Linux build with `--features ep-cuda` registers CUDA for `auto` and `cuda`; it has not been run on GPU hardware. An unknown name is ignored with a warning.
- `OPENMIXER_STEMS_ORT`: ONNX Runtime session options as a comma-separated `key=value` list over the shipped defaults (`om-stems/src/ort_options.rs`, `OrtOptions`), for example `arena=on,shrink=off,threads=8`. Keys: `threads` (a count or `auto`), `opt` (`off`, `basic`, `extended`, `layout`, `all`), and the switches `arena`, `pattern`, `shrink`, `init-device-alloc` (`on`/`off`). Used for memory measurement; applies to offline and live sessions, only with the `onnx` feature; an invalid value is ignored with a warning.
- `OPENMIXER_LOG`: the most detailed log level printed to stderr, `error`, `warn`, `info` (default), `debug` or `trace` (`openmixer/src/logging.rs`).

`cargo run -p openmixer -- --headless --smoke --mock-stems` also checks live stems on the mock network (benchmark, track load through the loader, separated audio on deck A) and prints the live stems status line before `smoke ok`.

## Build setup and cost rule

- **sccache (Linux, optional):** to share compiled dependencies between worktrees, install `sccache` and put this in `~/.cargo/config.toml`:

```toml
[build]
rustc-wrapper = "sccache"
incremental = false
```

- **Cost rule for agents:** while working use `cargo check -p <crate>` and the touched crates' tests with `-j 4`. Run full clippy, workspace tests and `cargo deny check` once per PR, at the end. At most two parallel agents on the 12-core shared host.

## Working on a constrained machine (WSL)

- WSL crashes under heavy builds. Run `nice -n 19 env CARGO_BUILD_JOBS=3 cargo ...`, one cargo process at a time, never in the background, and never clippy and test in one command. Agents sharing a checkout serialise with `flock /tmp/openmixer-cargo.lock`.
- Agents on separate worktrees that share a `CARGO_TARGET_DIR` can see each other's output as fresh: touch the files you changed before testing, and check the new tests actually ran.
- Check `free -m` first. Do not build the window crate unless more than 6 GB is free.
- GUI runs: use `WAYLAND_DISPLAY=` to force X11.
- `soak_short` (`crates/om-audio/tests/soak.rs`) can flake once under load; rerun it alone.
- Git corruption recovery: delete zero-byte files under `.git/objects`, run `git fetch --refetch origin`, then reset the branch to `origin/<branch>`.
- Never play audio; use the mock device. Screenshots only with `import -silent`, into temp dirs, at most 6 per task.
- Agents default to haiku; use sonnet for audio-thread or design-heavy work. Review once per phase. Push after every step.

## Tauri window (web front end)

The web front end of ADR 0009 (`om-ui-tauri`, the `gui-tauri` feature of `openmixer`, on by default). What it is and how it works: [docs/features/tauri-trial.md](../features/tauri-trial.md).

- **Linux packages:** `sudo apt-get install libwebkit2gtk-4.1-dev` (it brings GTK 3 and libsoup 3). `om-ui-tauri` is a workspace member, so `cargo check`, `clippy` and `test --workspace` need it even without the feature.
- **Node:** 22.12 or newer on an even release (22, 24, 26 or later), with npm (Vite 8 and Vitest 5 refuse 23 and 25). Ubuntu's packaged Node is older. Dependencies are pinned in `web/package-lock.json`; install with `npm ci`.
- **Front end:** build it before the cargo build that should show it; the files in `web/dist` are embedded at compile time.

```bash
cd crates/om-ui-tauri/web
npm ci
npm run build      # copies resources/fonts into public/fonts, then vite build into dist/
npm test           # Vitest
npm run check      # svelte-check, warnings fail
cd -
```

- **Placeholder:** without `web/dist/index.html`, `crates/om-ui-tauri/build.rs` writes a one-line placeholder page there, so the crate and the workspace compile without Node. The window is then blank and `--smoke` fails with "the front end never called ready (is web/dist built?)". `npm run build` replaces it.
- **Cargo:**

```bash
cargo run -p openmixer -- --mock-device [--demo-library | --demo-scene=NAME]
tools/package.sh [--docker] [--bundles deb,rpm,appimage]   # installers into target/packages/<os>/
cargo run -p openmixer -- --mock-device --smoke
nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p om-ui-bridge
nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p om-ui-tauri
nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p openmixer   # needs a display and web/dist
```

- **CI:** the `web` job of `.github/workflows/rust.yml` (every pull request) installs Node 22, runs `npm ci`, `npm run build`, `npm test` and `npm run check` in `web/`. The `window` job of `.github/workflows/pre-release.yml` (a `v*` tag or by hand) also runs `xvfb-run -a cargo test -p openmixer`. The `lint` job's apt line carries `libwebkit2gtk-4.1-dev` because its workspace-wide clippy builds `om-ui-tauri` (against the placeholder page, without Node); the `test` job in `pre-release.yml` leaves the `openmixer` window tests to `window` and runs that package headless. The soak job in `pre-release.yml` builds headless.
- **Bench:** `tools/ui-bench.sh tauri <seconds> [args...]` measures CPU and memory of a built binary (`OPENMIXER_BIN`, default `target/debug/openmixer`; the script never builds) and merges in the window's frame report. `tools/ui-bench.sh --self-test` checks its arithmetic. Fields and flags: the feature page.
- **Drive:** `python3 tools/ui-drive.py` presses, drags, scrolls and types into a built binary with XTest and checks each interaction against the engine (Linux X11 or WSLg; it moves the real pointer, so keep off the mouse for its two and a half minutes). Usage and limits: the feature page, "Driving the window".
- **WSL:** run the window with `WAYLAND_DISPLAY=` (the tests and the bench script set it). On Linux the app sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` unless it is already set, in `om_ui_tauri::prepare_environment`, which `gui_tauri::main` calls before any thread starts (ADR 0009: under WSL software rendering it cut CPU from 213% to 56%). If `npm` resolves to a Windows install, put a Linux Node first on `PATH` ([troubleshooting](../troubleshooting.md)). Run the window with `--mock-device` here: without it, it opens the sound card.

## Test support

`crates/om-testing` holds the helpers the crates share in their tests: `wav` (fixture writers and a reader), `signals` (deterministic sines, noise and impulse trains), `mix` (a synthetic 120 BPM music-like track), `level` (dB, peak and RMS), `wait` (`wait_until` and `assert_eventually!`) and `fs::TempDir`. Reuse these instead of writing a new WAV writer, sine or poll loop. Waits poll for the condition they expect, with a timeout; never sleep a fixed time to wait for something to happen. It is a dev-dependency only: no shipped crate may depend on it.


## Testing

- TDD for engine and analysis logic
- Golden-vector fixtures (kept in the crates' test modules and `fixtures/`)
- Property tests (`proptest`) for parsers and search
- Metric tests for DSP accuracy; `divan` benchmarks (`cargo bench -p om-engine`, `-p om-analysis`) for the audio-thread and analysis hot loops
- Real-time tests: render the engine inside `assert_no_alloc`
- Screenshot tests for UI (planned)
