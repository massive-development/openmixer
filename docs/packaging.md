# Packaging and release audit

This note records how OpenMixer's installers are built and what was checked for the packaging review in issue #169. User-facing install and first-run steps are in [docs/user-guide.md](user-guide.md).

Audited against `main` at `c0c5698f` (2026-12-23). No packages were built during this audit: the container has no display and is rootless, so only shell syntax, help output, configuration and workflow-source checks were run. No audio was played.

## What exists

- `tools/package.sh` (executable, mode 100755) builds installers for the host OS:
  - Linux: `.deb`, `.rpm`, `.AppImage`
  - Windows from Git Bash: `.msi` and the NSIS setup `.exe`
  - macOS: `.app` (zipped as `.app.zip`) and `.dmg`
- Output lands in `target/packages/<os>/` with `SHA256SUMS-<os>.txt` beside the packages. A GPG key additionally produces `SHA256SUMS-<os>.txt.asc`, and on Linux embeds a signature in the AppImage.
- `tools/package.sh --docker` builds Linux packages in Debian 12 (`tools/package/Dockerfile`, glibc 2.36) with separate target, cargo registry, rustup and `node_modules` volumes.
- `.github/workflows/package.yml` runs on:
  - `workflow_dispatch`
  - a `v*` tag
  - a pull request that changes one of the packaging files (`tools/package.sh`, `tools/package/**`, `crates/om-ui-tauri/tauri.conf.json`, `tauri.bundle.json`, `icons/**`, or the workflow itself)
- The workflow matrix is `ubuntu-22.04`, `windows-2022`, `macos-latest` (Apple silicon). Ubuntu 22.04 is chosen as the oldest GitHub runner glibc (2.35), so workflow-built Linux packages target glibc 2.35 and newer; the `--docker` build targets glibc 2.36 and newer.
- `crates/om-ui-tauri/tauri.conf.json` keeps `bundle.active: false`; `crates/om-ui-tauri/tauri.bundle.json` enables bundling and is merged over it by `tauri bundle`. `mainBinaryName` is `openmixer`, and `licenseFile: ../../LICENSE` resolves to the repository `LICENSE`.
- The packaged binary is built with `--release --locked -p openmixer --no-default-features --features gui-tauri,realtime-dbus` (Linux) or `gui-tauri` (Windows/macOS). Optional features `onnx`, `clap` and `ffmpeg` are **not** enabled in these packages.
- Workspace version (`Cargo.toml`), `crates/om-ui-tauri/web/package.json` and the release notes file `docs/releases/v0.1.0-alpha.2.md` all currently read `0.1.0-alpha.2`. Pre-releases are rewritten for formats that reject them:
  - `.msi`: `major.minor.patch.build`, with `alpha.N` as `N`, `beta.N` as `100+N`, `rc.N` as `200+N`, and a final release as `999`
  - `.rpm`: core version plus release `0.<pre-release>` (for example `0.1.0` / `0.alpha.2`)
  - `.deb`: keeps the pre-release string

## Release and signing state

At the time of this audit:

- The only published GitHub release and tag is `v0.1.0-alpha.1`, a source-only pre-release.
- `v0.1.0-alpha.2` has release notes on `main` but no tag or release. Packaged output from the package workflow is workflow artifacts on demand/PRs, and a **draft** GitHub release on a `v*` tag that a person checks and publishes by hand.
- Nothing is signed unless the corresponding secrets or variables are configured:

| Target | Without keys | With keys / secrets |
|---|---|---|
| Checksums | `SHA256SUMS-<os>.txt` | Also `.asc` detached GPG signature (`GPG_PRIVATE_KEY`, `GPG_PASSPHRASE`; locally `OPENMIXER_GPG_KEY`, `OPENMIXER_GPG_PASSPHRASE`) |
| AppImage | Unsigned | Embedded GPG signature (not with `--docker`, which has no keyring; the container run's checksums are signed on the host afterwards) |
| macOS `.app` / `.dmg` | Ad hoc signed (`signingIdentity: "-"`) and not notarised | Developer ID signing and notarisation when the Apple credentials are set |
| Windows `.msi` / setup `.exe` | Unsigned | Signed by SignPath in CI outside pull requests (`tools/package/signpath-windows-installers.xml`); the app inside the installer is still not signed |
| Build provenance | No attestation on pull requests | GitHub build provenance attestation on non-PR runs |

Verification commands documented for users:

```bash
sha256sum -c SHA256SUMS-linux.txt          # macOS: shasum -a 256 -c
gpg --verify SHA256SUMS-linux.txt.asc SHA256SUMS-linux.txt
gh attestation verify <file> --repo massive-development/openmixer
```

## Audit checks

- `bash -n tools/package.sh` and `bash -n tools/package/checksums.sh`: syntax OK.
- `tools/package.sh --help`: exits 0 and prints the documented options.
- Both `tools/package.sh` and `tools/package/checksums.sh` are tracked executable (`100755`), so workflow `run: tools/package.sh` and `collect`'s call to `checksums.sh` have executable bits.
- `package.yml` calls `tools/package.sh`, reruns `checksums.sh` after copying SignPath-signed Windows installers, attests the final `target/packages/*/*` files, and the release job excludes the intermediate unsigned Windows artifact.
- `--docker` bundle-argument expansion (`${0:+--bundles "$0"}`) was checked as a shell expression; comma-separated `--bundles deb,rpm` expands as two arguments, and an empty value expands to none.
- Docker's `APPIMAGE_EXTRACT_AND_RUN=1` covers AppImage creation in a container without FUSE; the GitHub Linux job does not set it. Verify AppImage bundling on the next package workflow run; if the runner lacks FUSE/libfuse2, set the same variable there.

## Findings and follow-ups

These were found while reviewing the scripts and the docs around them; no packaging code was changed in this docs-only change.

1. **`--settings[=TAB]` is parsed but not wired to the Tauri window.** `crates/openmixer/src/flags.rs` parses and tests `--settings` / `--settings=TAB`, but nothing in `main.rs` or `gui_tauri.rs` calls it. The Tauri window opens Settings from the top-bar button; the old GPUI behaviour is gone. Either wire the flag to the overlay or remove/mark the parser unused. Do not advertise it as a working flag meanwhile.
2. **Demo flags have narrower behaviour than their names suggest in the Tauri window.** `--demo-map` attaches the mock MIDI backend and loads the demo map into the scratch folder, but it does not force the silent mock audio device or a scratch library: without `--mock-device` it opens the real audio path, and it still opens the user's library. `--demo-library` and `--demo-scene` are the flags that switch audio, library, samples and stems to the scratch/mock path. `--demo-automix` and `--demo-record` are still in `DEMO_FLAGS` but stage nothing in this window; they still make `device.demo_run` true, which suppresses the mock banner and redirects preference saves to the scratch folder while audio and the user library may still be real. Consider tightening `demo_run` handling or removing the unused flags.
3. **`docs/releases/v0.1.0-alpha.2.md` is stale as current documentation.** Its "Known limits" still say the web interface has no settings page and no MIDI/plugin support, which is no longer true on `main`. That is acceptable only as a historical snapshot for the alpha.2 tag; refresh it before tagging or publishing `v0.1.0-alpha.2`.
4. **Parallel docs PR #344 overlaps some stale statements seen at `c0c5698f`:** `docs/features/tauri-trial.md` (demo-flag wording, window size comment) and `docs/features/recording.md` (`--settings=recording` from the removed GPUI window), plus `docs/guidelines/build.md`. #344 refreshes those files; recheck them after it merges rather than duplicating edits here.
5. **Package CI coverage is deliberately narrow.** The package workflow's pull-request trigger only watches packaging paths, not `Cargo.toml`, `Cargo.lock`, the web dependency locks or ordinary source changes. A normal PR can therefore change what an installer contains without running the package workflow; manual dispatch or a tag runs it. Consider adding lockfile triggers if installer regressions need PR gating.
6. **No CI install/launch smoke test of built packages.** The workflow builds, signs where configured, attests and uploads artifacts, but does not install or launch the produced `.deb`/`.rpm`/AppImage/`.msi`/`.dmg` before publishing a draft release. Trying packages on real machines before publishing remains a manual step.
