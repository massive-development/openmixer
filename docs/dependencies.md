# Dependencies added in the platform refresh

- `rubato`: sample-rate conversion (sampler load, stems) and deck varispeed.
- `ebur128`: EBU R128 loudness metering in `om-engine`.
- `midir`: MIDI I/O in `om-controllers`.
- `realfft` and `ureq` (both already in the lock file) and `rtrb` are reused by `om-lighting`: the spectrum FFT, WLED's JSON API over plain HTTP, and the master tap.
- `mdns-sd` (MIT or Apache-2.0, blocking API, no async runtime): the on-request WLED device search in `om-lighting`.
- `tempfile`: private copy of another program's database during an import in `om-library` (elsewhere tests only); `rusqlite` has its `limits` feature on there, to cap values from such a file.
- `walkdir`: library folder scans in `om-library`; `bytemuck`: sample casts in the optional ffmpeg decode path of `om-engine`.
- `divan` (dev-dependency): benches in `om-engine` and `om-analysis`.
- Not adopted after evaluation: `rfd`, `arboard`, `tray-icon` (the first two were weighed against GPUI's own file picker and clipboard, the third against GPUI's loop, both gone with GPUI; `openmixer-workbench/docs/spikes/DECISIONS.md`).
- `clack-host`, `clack-extensions`: CLAP hosting, behind the optional `clap` feature of `om-plugins`; `clack-plugin` builds the CLAP test fixture (`examples/plugins/clap-gain-fixture`).
- `cpal` `realtime-dbus`: `om-audio` feature (needs `libdbus-1-dev`) for Linux real-time priority; `openmixer` forwards it and enables it by default.
- `souvlaki` 0.9.3 (`default-features = false`, `use_zbus`, MIT) in `om-ui-tauri`: OS media keys and now-playing (MPRIS on Linux, SMTC on Windows, remote command centre on macOS), restored for the Tauri window (#323). On Linux, `zbus` 5 is also a direct dependency of `om-ui-tauri` to probe the session bus and check that `org.mpris.MediaPlayer2.openmixer` has no owner before `souvlaki` attaches, so headless runs and a second instance fail softly instead of hitting `souvlaki`'s panic. A late bus loss or name race after that probe can still panic inside `souvlaki`'s detached zbus service thread (upstream `unwrap`); the app survives and the worker attaches again, but the panic message may reach stderr. `souvlaki` also advertises next/previous/seek controls with no API to disable them; the app ignores those events.

The Discord token's keychain: `keyring` 4, plus its own parts `keyring-core` 1 and, on Linux, `zbus-secret-service-keyring-store` 1. `openmixer` uses the Linux store directly to open a D-Bus connection per call, because `keyring` keeps its first connection for good. `deny.toml` excepts RUSTSEC-2026-0724 until these and `souvlaki` can use a fixed `zbus`.

Added for HID controllers (#143): `hidapi` 2.6 (MIT) in `om-controllers`, with `linux-native-basic-udev` and `windows-native` so Linux and Windows build no C and need no system package; macOS builds the bundled C hidapi (BSD option). See [HID controllers](features/hid-controllers.md).

Added for Ableton Link (#444): `rusty_link` 0.4.9 (GPL-2.0-or-later) in `om-link`. It wraps Ableton's own C++ library, bundled in the crate, behind a safe API, so our code has no `unsafe` for it. It needs CMake, a C++ compiler and libclang to build, and brings a second `bindgen` (0.72 beside 0.71). See [Link](features/link.md).

Added for the web front end (ADR 0009, accepted 2026-11-16; `om-ui-tauri`, the `gui-tauri` feature of `openmixer`):

- `tauri` 2 and `tauri-build` 2 (build dependency), with `serde` for the command payloads; `tauri-plugin-dialog` 2.8 with `@tauri-apps/plugin-dialog` 2.8.4 for the system file and folder dialogs; Linux needs `libwebkit2gtk-4.1-dev`.
- Front-end toolchain in `crates/om-ui-tauri/web` (npm, pinned in `package-lock.json`): `@tauri-apps/api` 2.12.4 and `@tauri-apps/plugin-dialog` 2.8.4; dev only: `@tauri-apps/cli` 2.12.4, `svelte` 5.57.3, `@sveltejs/vite-plugin-svelte` 7.3.1, `vite` 8.3.5, `vitest` 5.0.5, `typescript` 5.9.3, `svelte-check` 4.7.7. Needs Node 22.12 or newer on an even release (22, 24 or 26+); Vite 8 and Vitest 5 refuse 23 and 25.
- Lucide icons (ISC), five glyphs copied into `web/src/lib/icons/icons.ts` with their licence.
- `notify-rust` 4.19 (`default-features = false`, feature `z`, so zbus and no system libdbus on Linux) for the Tauri window's OS notifications when a recording stops and when the stem queue empties (`crates/om-ui-tauri/src/notifications.rs`). It replaced the notify-rust that GPUI linked internally; delivery runs on its own worker thread and fails soft when no notification service is reachable.
- `keepawake` 0.6.1 (MIT) in `om-ui-tauri`: keeps displays awake while the video output is open or a deck plays (`crates/om-ui-tauri/src/awake.rs`); zbus on Linux (no system libdbus), `windows` on Windows, `objc2-io-kit` on macOS; brings `derive_builder`. `gtk` 0.18, already linked by Tauri, is now also a direct Linux dependency for fullscreen on a chosen monitor.
- `notify` 9.0.1 (CC0-1.0; `notify-types` MIT/Apache-2.0, `xxhash-rust` BSL-1.0) in `om-library` for OS filesystem events in `watch_folders.rs`, debounced into one scan after a quiet window and falling back to interval polling when a watcher cannot start or fails.

`ctrlc` 3.4 (MIT or Apache-2.0, `termination` feature) in `om-ui-tauri`: SIGTERM, SIGINT, SIGHUP and the Windows console events ask the app to exit, so recordings are finished and preferences saved.
