# Common issues

## cpal fails to build on Linux (missing `alsa.pc`)
**Solution:** Install `libasound2-dev pkg-config`

## `rubberband-sys` fails with a missing `libclang`
**Solution:** Install `libclang-dev` (bindgen needs it)

## `rusty_link` fails with `is cmake not installed?`
**Solution:** Install CMake (`cmake` on Linux, `brew install cmake` on macOS, the installer or Visual Studio's CMake component on Windows)

## `libdbus-1` not found
**Solution:** Install `libdbus-1-dev`; the default `realtime-dbus` feature of `openmixer` needs it. Build with `--no-default-features` to go without it

## `cargo deny check` fails on a licence
**Solution:** Find the crate with `cargo deny check licenses`; replace it or confirm the licence is AGPL-compatible before adding it to `deny.toml`

## The Tauri window opens blank, or its `--smoke` fails with "never called ready"
**Solution:** The front end was not built, so `build.rs` put a placeholder page in `crates/om-ui-tauri/web/dist`. Run `npm ci && npm run build` in `crates/om-ui-tauri/web`, then build the binary again: the page is embedded at compile time. See `docs/features/tauri-trial.md`

## `npm` fails under WSL, or the front end's tools refuse the Node version
**Solution:** `npm` may resolve to a Windows install (`/mnt/c/...` on `PATH`), and the distribution's `node` may be too old (Vite 8 and Vitest 5 need 22.12 or newer). Put a Linux Node 22 or 24 first on `PATH`, for example from nvm: `export PATH=$HOME/.nvm/versions/node/<v22.x>/bin:$PATH`, and check with `which npm node` and `node --version`

## The window does not open under WSLg
**Solution:** Run it with `WAYLAND_DISPLAY=` (empty) so it uses X11, as the build guide, the Tauri window tests and `tools/ui-bench.sh` do
