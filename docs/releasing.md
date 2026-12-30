# Releasing OpenMixer

This is the procedure for every tagged release, up to and including 1.0. It covers versions to bump, the checks to run before tagging, install checks per system, signing, and the legal gate. Packaging mechanics are in [docs/packaging.md](packaging.md); sign-in details for contributors are in [docs/guidelines/pull-requests.md](guidelines/pull-requests.md).

## 1. Versions to bump

In one pull request on `main` (never direct):

1. Workspace version in `Cargo.toml` (`[workspace.package] version`), which every crate inherits and which is also `openmixer --version` (`om_core::VERSION`).
2. `version` in `crates/om-ui-tauri/web/package.json` and the root entries in `crates/om-ui-tauri/web/package-lock.json` (`npm install --package-lock-only` from `crates/om-ui-tauri/web` keeps them in step with no network surprises).
3. Add `docs/releases/v<version>.md` with the user-facing notes: what changed, the known limits, and the packages table. The package `release` job requires this file on a tag; missing notes fail the draft release.
4. Run `tools/package/generate-notices.sh` if the lockfiles changed and commit `THIRD-PARTY-NOTICES.txt` if it differs.
5. Update `NOTICE` or `docs/legal/asset-provenance.csv` if a dependency, font, icon or model changed.

A version with `-` (for example `1.0.0-alpha.3`, `1.0.0-rc.1`) is a pre-release: `tools/package.sh` leaves stem separation out of its packages. A final version (`1.0.0`) enables `onnx` and stages the pinned ONNX Runtime CPU library in the installers. Override with `--stems` / `--no-stems` only for testing.

## 2. Pre-tag checks

Run locally on the final commit (WSL: one cargo process at a time, see [build.md](guidelines/build.md)):

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
cargo test --workspace --exclude openmixer
cargo test -p openmixer --no-default-features
(cd crates/om-ui-tauri/web && npm ci && npm run build && npm test && npm run check)
tools/package/generate-notices.sh --check
```

Plus the heavy jobs before the tag is pushed, by starting `.github/workflows/pre-release.yml` by hand (`workflow_dispatch`) on the release commit and waiting for `test`, `window`, `onnx`, `soak`, `cargo deny` and `legal guards` to pass. Pushing to `main` also runs the workspace `test` job; the weekly schedule runs the soak, `cargo deny` and the legal guards. `rust.yml` runs on every pull request; the `main` ruleset requires its `lint (ubuntu-24.04)`, `web (linux)`, `cargo deny (licences and bans)` and `legal guards (no ASIO SDK)` checks (the legal guards job also runs the notices check).

Before tagging, also build installers for the host OS and, where possible, the other systems through the manual `Package` workflow:

```bash
tools/package.sh                    # host OS, all bundle types
tools/package.sh --bundles deb      # one type
tools/package.sh --docker           # Linux in Debian 12 (glibc 2.36 floor)
```

Builds are unsigned without keys; see Signing below. Check `bash -n tools/package.sh`, `tools/package.sh --help`, and `node tools/package/fetch-ort.mjs --help`-equivalent invocations when packaging scripts change.

## 3. Install checks per system

Try every produced package on a machine (or clean VM) without a source build and without the Visual C++ Redistributable preinstalled on Windows. Tick only what you actually saw; record failures against the draft release.

### All systems

- Start the installed app with `--version`: it prints the tagged version.
- Start the installed app with `--mock-device`: the window opens, no mock banner is expected with the real device, the settings overlay opens, and **Settings → About** shows the same version, `https://github.com/massive-development/openmixer`, and the third-party notices text.
- Confirm the installed files include `licenses/LICENSE`, `licenses/NOTICE`, `licenses/THIRD-PARTY-NOTICES.txt` and `licenses/fonts/{Sansation-OFL.txt,SourceSans3-OFL.txt,UbuntuMono-UFL.txt}` inside the app's resource directory.
- Verify checksums and signatures against the downloaded `SHA256SUMS-<os>.txt`: `sha256sum -c SHA256SUMS-linux.txt` (`shasum -a 256 -c` on macOS), `gpg --verify SHA256SUMS-linux.txt.asc SHA256SUMS-linux.txt`, and `gh attestation verify <file> --repo massive-development/openmixer`.
- In a 1.0 release, confirm stems: `licenses/onnxruntime/LICENSE` and `ThirdPartyNotices.txt` are present, the ONNX Runtime library is installed in the location below, Settings → Stems reports the model/licence state (model download still behind the licence prompt), and `--headless --smoke` still exits 0 even if the runtime library is removed (missing runtime costs stems, not the app).

### Linux

- Debian/Ubuntu: `sudo apt install ./OpenMixer_<version>_amd64.deb`; RPM: `rpm -i OpenMixer-<version>-1.x86_64.rpm` (or the distro equivalent); AppImage: `chmod +x` and run it (it extracts the same `/usr/lib/OpenMixer` resources).
- Check `dpkg-deb -c` / `rpm -qlp` list `licenses/` under `/usr/lib/OpenMixer/`; policies require only `libasound2`, `libdbus-1-3`, `libstdc++6` and `libgcc-s1` (Debian/Ubuntu; RPM equivalents otherwise).
- On a 1.0 package, `/usr/lib/OpenMixer/libonnxruntime.so.1` exists; `/usr/bin/openmixer` starts on glibc 2.35 (Ubuntu 22.04) or newer, and the Docker build on 2.36 or newer. The CI step checks the runtime needs no newer than GLIBC 2.27, and the package workflow checks the `.deb`, `.rpm` and AppImage contents.

### Windows

- Install the `.msi` or the NSIS setup `.exe` on a clean Windows 10/11 machine without the VC++ Redistributable. The app must start: `openmixer.exe` imports the MSVC runtime and the installers ship `msvcp140.dll`, `msvcp140_1.dll`, `vcruntime140.dll` and `vcruntime140_1.dll` beside it (`bundleVCRuntime: true`). The package workflow extracts the MSI (`msiexec /a`) and runs `tools/package/binary_check.py verify-pe` over `openmixer.exe` and, in a 1.0 package, `onnxruntime.dll` so a missing runtime DLL fails CI.
- Accept the AGPL page in the setup; check the app directory has `licenses/` (`LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.txt`, font licences) and, for 1.0, `onnxruntime.dll` with `licenses/onnxruntime/`.
- If signing is configured (SignPath), check the `.msi` and setup `.exe` signatures; see Signing for the `onnxruntime.dll` gap.

### macOS

- Open the `.dmg` / zipped `.app` on macOS 13.4 or newer (Apple silicon; the .app is arm64). Without Developer ID keys the app is ad hoc signed: open once, then **Open Anyway**.
- Check `OpenMixer.app/Contents/Resources/licenses/` has all licence texts. In a 1.0 package, `OpenMixer.app/Contents/Frameworks/libonnxruntime.dylib` is present and signed with the app; the CI check verifies its minimum macOS version is 13.4 (matching `minimumSystemVersion`: the pinned ONNX Runtime 1.23.2 needs 13.4; 1.32 needs 14.0).
- With Apple credentials, verify `codesign --verify --deep --strict OpenMixer.app`, `spctl -a -vv OpenMixer.app` and notarisation/stapling before publishing.

## 4. Signing

| What | How / keys |
|---|---|
| Checksums, every OS | `GPG_PRIVATE_KEY`, `GPG_PASSPHRASE` (locally `OPENMIXER_GPG_KEY`, `OPENMIXER_GPG_PASSPHRASE`) produce `SHA256SUMS-<os>.txt.asc` and an embedded AppImage signature. |
| macOS `.app`, `.dmg`, frameworks | `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_API_ISSUER`, `APPLE_API_KEY`, `APPLE_API_KEY_P8`. Tauri signs the main binary, the embedded `libonnxruntime.dylib` framework and the bundle, then notarises. Without them the app is ad hoc signed (`signingIdentity: "-"`). |
| Windows installers | SignPath signs the uploaded `.msi`/`.exe` after `package.sh` (secrets `SIGNPATH_API_TOKEN`; vars `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG`, `SIGNPATH_SIGNING_POLICY_SLUG`). The configuration is `tools/package/signpath-windows-installers.xml`. |
| Windows `onnxruntime.dll` | `tools/package.sh` runs `OPENMIXER_WINDOWS_SIGN_COMMAND` on the staged DLL before bundling when set (the DLL path is appended; use `signtool`/`osslsigncode` with a certificate). Tauri's own signer also covers configured resources when a certificate/signCommand is set. **Follow-up:** the SignPath flow signs the installers only, so the DLL inside a CI-built 1.0 package stays unsigned until a SignPath artifact configuration or certificate signs it; do not publish a 1.0 Windows installer with an unsigned DLL. |
| Build provenance | GitHub build provenance attestation on every non-PR package run; verify with `gh attestation verify`. |

Never put keys in the repository; forks and pull requests build unsigned packages without secrets.

## 5. Legal gate

Before tagging and again before publishing the draft:

- `cargo deny check` passes (`deny.toml`: licences, bans, advisories).
- `legal guards` passes: no ASIO SDK anywhere in the tracked tree, and `tools/package/generate-notices.sh --check` confirms `THIRD-PARTY-NOTICES.txt` matches `Cargo.lock` and the web lockfile.
- `NOTICE` and `docs/legal/asset-provenance.csv` match the shipped components: Tauri (not GPUI), Ableton Link's GPL-2.0-or-later choice, npm packages, fonts and icons.
- Model weights: still never bundled. Before hosting the converted htdemucs model, confirm its exact copyright line and that distribution is acceptable given that its training data includes research-licensed music; the download stays behind the licence prompt (`docs/legal/asset-provenance.csv`, ADR 0001, ADR 0010). The app already looks for `models/htdemucs.manifest.json` beside the library or in the installed app resources (or `OPENMIXER_STEMS_MANIFEST`); once a hosted manifest exists, place it at `resources/models/htdemucs.manifest.json` (or pass `OPENMIXER_STEMS_MANIFEST`) and `tools/package.sh` stages it into 1.0 packages. That hosting + copyright confirmation is an external blocker, not a code gap.
- `DirectML.dll` is not in packages; keep `ep-directml` off until its redistribution terms are reviewed.
- The tag's source archive plus the repository satisfy AGPL-3.0 source availability; the About page and NOTICE name the source URL.

## 6. Tag, draft release, publish

1. Merge the version/notes PR into `main` and confirm the push-to-main `Pre-release` test job passed.
2. `git tag -a v<version> -m "OpenMixer <version>" && git push origin v<version>`.
3. Wait for the tag's `Pre-release` and `Package` runs. `Package` builds Linux, Windows and macOS installers, verifies licence files and (for 1.0) the runtime/linker floors, signs where configured, attests, and creates a **draft** GitHub release with `docs/releases/v<version>.md` followed by the merged pull-request list.
4. Run the install checks from section 3 on the draft's artifacts.
5. Publish the draft by hand. For a pre-release tag (`-` in the version) keep the GitHub pre-release flag.
