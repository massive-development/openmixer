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
  - a pull request that changes one of the packaging files (`tools/package.sh`, `tools/package/**`, `crates/om-ui-tauri/tauri.conf.json`, `tauri.bundle.json`, `icons/**`, or the workflow itself); pull-request runs build the bundles without the window smoke check (`OPENMIXER_SMOKE=0`)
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

These were found while reviewing the scripts and the docs around them; no packaging code was changed in that docs-only change. Findings 1–4 have since been addressed on `main` (#344/#346 and the alpha.2 release-notes refresh); they stay here as audit history.

1. **Resolved in #346:** `--settings[=TAB]` is wired to the Tauri settings overlay, and an unknown tab is refused at startup.
2. **Resolved in #346:** every `--demo-*` flag now runs as a mock/scratch demo (no sound card, scratch library and preferences); `--demo-automix` and `--demo-record` still stage nothing in this window, and the user guide says so.
3. **Resolved:** `docs/releases/v0.1.0-alpha.2.md` was refreshed against current `main`, with honest unverified limits and draft-release status.
4. **Resolved by #344:** `docs/features/tauri-trial.md`, `docs/features/recording.md` and `docs/guidelines/build.md` were refreshed after the docs PRs merged.
5. **Package CI coverage is deliberately narrow.** The package workflow's pull-request trigger only watches packaging paths, not `Cargo.toml`, `Cargo.lock`, the web dependency locks or ordinary source changes. A normal PR can therefore change what an installer contains without running the package workflow; manual dispatch or a tag runs it. Consider adding lockfile triggers if installer regressions need PR gating.
6. **No CI install/launch smoke test of built packages.** On Windows and macOS, `tools/package.sh` runs the release binary with `--mock-device --smoke` before bundling, which checks that the binary and its front end start (macOS proven on the package workflow's `macos-latest` runner, an Apple-silicon Aqua session). It is a pre-release check: `package.yml` sets `OPENMIXER_SMOKE=0` on pull requests, so the smoke runs on a `v*` tag or by hand. The workflow builds, signs where configured, attests and uploads artifacts, but does not install or launch the produced `.deb`/`.rpm`/AppImage/`.msi`/`.dmg` before publishing a draft release. Trying packages on real machines before publishing remains a manual step.
