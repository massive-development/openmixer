#!/usr/bin/env bash
# Builds the installers for the OS it runs on: Linux .deb, .rpm and .AppImage; Windows .msi and
# setup .exe (run from Git Bash); macOS .app and .dmg. The app is the Tauri window
# (the default `gui-tauri` feature). Packages land in target/packages/<os>/.
#
#   tools/package.sh                   # this OS, every bundle type
#   tools/package.sh --bundles deb     # some bundle types (comma separated)
#   tools/package.sh --target aarch64-apple-darwin
#   tools/package.sh --docker          # Linux packages in a container (tools/package/Dockerfile)
#
# Stem separation (the `onnx` feature + pinned ONNX Runtime CPU library beside the app):
# 1.0 installers include it (a final version with no `-` in Cargo.toml); alpha pre-releases
# leave it out. Override with --stems or --no-stems (or OPENMIXER_STEMS=1/0).
#
# Signing, each step only when its keys are set (docs/features/tauri-trial.md, "Signing"):
#   OPENMIXER_GPG_KEY (+ OPENMIXER_GPG_PASSPHRASE)  GPG-signs SHA256SUMS-<os>.txt, and on Linux
#                                                   embeds a signature in the AppImage
#   APPLE_CERTIFICATE, APPLE_SIGNING_IDENTITY, ...  Developer ID signing and notarisation (Tauri);
#                                                   without them the .app is signed ad hoc
# Windows installers are signed in CI by SignPath, after this script. CI runs this on each OS
# (.github/workflows/package.yml).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WEB="$ROOT/crates/om-ui-tauri/web"
BUNDLES=""
TARGET=""
DOCKER=0
STEMS_CONFIG=""

usage() {
    sed -n '2,/^set -e/p' "${BASH_SOURCE[0]}" | sed '$d; s/^# \{0,1\}//'
    exit "${1:-0}"
}

parse_args() {
    while [ $# -gt 0 ]; do
        case "$1" in
            --bundles) BUNDLES="${2:?--bundles needs a list}"; shift 2 ;;
            --target) TARGET="${2:?--target needs a triple}"; shift 2 ;;
            --docker) DOCKER=1; shift ;;
            --stems) OPENMIXER_STEMS=1; shift ;;
            --no-stems) OPENMIXER_STEMS=0; shift ;;
            -h|--help) usage 0 ;;
            *) echo "package.sh: unknown argument $1" >&2; usage 1 ;;
        esac
    done
}

host_os() {
    case "$(uname -s)" in
        Linux) echo linux ;;
        Darwin) echo macos ;;
        MINGW*|MSYS*|CYGWIN*) echo windows ;;
        *) echo "package.sh: unsupported OS $(uname -s)" >&2; exit 1 ;;
    esac
}

# Stem separation is on for final releases, off for alpha/beta/rc pre-releases, unless overridden.
stems_enabled() {
    case "${OPENMIXER_STEMS:-}" in
        1|true|yes) return 0 ;;
        0|false|no) return 1 ;;
    esac
    case "$(app_version)" in *-*) return 1 ;; *) return 0 ;; esac
}

# Real-time audio priority over D-Bus exists only on Linux (see om-audio).
features() {
    local list="gui-tauri"
    if [ "$1" = linux ]; then list="gui-tauri,realtime-dbus"; fi
    if stems_enabled; then list="$list,onnx"; fi
    echo "$list"
}

host_triple() {
    if [ -n "$TARGET" ]; then echo "$TARGET"; return; fi
    rustc -vV | sed -n 's/^host: //p'
}

# Downloads and verifies the pinned ONNX Runtime CPU library (tools/package/fetch-ort.mjs) and
# prepares the Tauri config fragment that bundles it with Microsoft's licence files. On Windows
# a local signer can be run first with OPENMIXER_WINDOWS_SIGN_COMMAND (the DLL path is appended);
# macOS code signing of the library happens with the app (bundle.macOS.frameworks).
stage_stems() {
    local os="$1" triple stage
    triple="$(host_triple)"
    stage="$ROOT/target/onnxruntime/$triple"
    local manifest="${OPENMIXER_STEMS_MANIFEST:-$ROOT/resources/models/htdemucs.manifest.json}"
    local extra=()
    [ -f "$manifest" ] && extra+=(--manifest "$manifest")
    node "$ROOT/tools/package/fetch-ort.mjs" --root "$ROOT" --triple "$triple" --stage "$stage" "${extra[@]}"
    if [ "$os" = windows ]; then
        local dll="$stage/onnxruntime.dll"
        if [ -n "${OPENMIXER_WINDOWS_SIGN_COMMAND:-}" ]; then
            read -r -a signer <<<"$OPENMIXER_WINDOWS_SIGN_COMMAND"
            "${signer[@]}" "$dll"
        else
            echo "package.sh: onnxruntime.dll stays unsigned here; CI signs Windows binaries with SignPath (docs/releasing.md)"
        fi
    fi
    STEMS_CONFIG="$stage/tauri-config.json"
}

# The front end is embedded at compile time, so it is built first.
build_web() {
    (cd "$WEB" && npm ci && npm run build)
}

build_binary() {
    local args=(build --release --locked -p openmixer --no-default-features --features "$(features "$1")")
    [ -n "$TARGET" ] && args+=(--target "$TARGET")
    (cd "$ROOT" && cargo "${args[@]}")
}

# A binary that links can still fail to start (a missing DLL, a front end that never loads), so the
# Windows and macOS release builds pass their window smoke check before bundling: GitHub's Windows
# and macOS runners run jobs in a logged-in GUI session, and the smoke waits for the front end to
# report ready. It is a pre-release check — package.yml sets OPENMIXER_SMOKE=0 on pull requests to
# skip it there — and the Linux package job has no display for it.
smoke_binary() {
    [ "$1" = windows ] || [ "$1" = macos ] || return 0
    case "${OPENMIXER_SMOKE:-1}" in 0|false) return 0 ;; esac
    local exe="${CARGO_TARGET_DIR:-$ROOT/target}/${TARGET:+$TARGET/}release/openmixer"
    if [ "$1" = windows ]; then exe="$exe.exe"; fi
    # From $ROOT, as cargo ran, so a relative CARGO_TARGET_DIR still resolves.
    (cd "$ROOT" && "$exe" --mock-device --smoke)
}

# The AppImage tool embeds a GPG signature when SIGN is set (Tauri's Linux signing).
appimage_signing() {
    [ "$1" = linux ] && [ -n "${OPENMIXER_GPG_KEY:-}" ] || return 0
    export SIGN=1 SIGN_KEY="$OPENMIXER_GPG_KEY"
    export APPIMAGETOOL_SIGN_PASSPHRASE="${OPENMIXER_GPG_PASSPHRASE:-}"
}

# The workspace version (Cargo.toml), e.g. 0.1.0-alpha.2.
app_version() {
    sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1
}

# An MSI version is numeric (major.minor.patch.build), so the pre-release becomes the build number
# in an order that keeps upgrades going forward: alpha.N is N, beta.N is 100+N, rc.N is 200+N, and
# the final release is 999.
msi_version() {
    local version="$1" core pre kind n
    core="${version%%-*}"
    [ "$core" = "$version" ] && { echo "$core.999"; return; }
    pre="${version#*-}"
    kind="${pre%%.*}"
    n="${pre##*.}"
    case "$kind" in
        alpha) echo "$core.$n" ;;
        beta) echo "$core.$((100 + n))" ;;
        rc) echo "$core.$((200 + n))" ;;
        *) echo "package.sh: no MSI version for pre-release $pre" >&2; exit 1 ;;
    esac
}

# Where the bundler writes, under the cargo target folder.
bundle_dir() {
    echo "${CARGO_TARGET_DIR:-$ROOT/target}/${TARGET:+$TARGET/}release/bundle"
}

# Emptied first, so a bundle type left from an earlier run is not collected. A pre-release .rpm is
# bundled on its own: rpm refuses '-' in a version, so it carries the pre-release in its release.
bundle() {
    rm -rf "$(bundle_dir)"
    local types="${BUNDLES:-$(default_bundles "$1")}"
    local rpm_config
    rpm_config="$(rpm_prerelease_config)"
    if [ -n "$rpm_config" ] && [[ ",$types," == *,rpm,* ]]; then
        types="$(echo ",$types," | sed 's/,rpm,/,/; s/^,//; s/,$//')"
        run_bundler "$1" rpm --config "$rpm_config"
    fi
    [ -n "$types" ] && run_bundler "$1" "$types"
    return 0
}

# The types `tauri bundle` makes on each OS when none are named.
default_bundles() {
    case "$1" in
        linux) echo "deb,rpm,appimage" ;;
        windows) echo "msi,nsis" ;;
        macos) echo "app,dmg" ;;
    esac
}

# For 0.1.0-alpha.2: version 0.1.0, release 0.alpha.2 (it sorts before the final release's 1).
rpm_prerelease_config() {
    local version core
    version="$(app_version)"
    core="${version%%-*}"
    [ "$core" = "$version" ] && return 0
    printf '{"version":"%s","bundle":{"linux":{"rpm":{"release":"0.%s"}}}}' "$core" "${version#*-}"
}

# `tauri bundle` for the `types` (comma separated), with any extra arguments.
run_bundler() {
    local os="$1" types="$2"
    shift 2
    local args=(bundle --ci --config tauri.bundle.json --bundles "$types" "$@")
    [ -n "$STEMS_CONFIG" ] && args+=(--config "$STEMS_CONFIG")
    if [ "$os" = windows ]; then
        args+=(--config "{\"bundle\":{\"windows\":{\"wix\":{\"version\":\"$(msi_version "$(app_version)")\"}}}}")
    fi
    [ -n "$TARGET" ] && args+=(--target "$TARGET")
    (cd "$ROOT/crates/om-ui-tauri" && "$WEB/node_modules/.bin/tauri" "${args[@]}")
}

# Copies the installers (not the intermediate folders) out of target/<triple>/release/bundle.
collect() {
    local from
    from="$(bundle_dir)"
    local to="$ROOT/target/packages/$1"
    rm -rf "$to" && mkdir -p "$to"
    find "$from" -maxdepth 2 -type f \
        \( -name '*.deb' -o -name '*.rpm' -o -name '*.AppImage' -o -name '*.msi' \
        -o -name '*.exe' -o -name '*.dmg' \) -exec cp {} "$to/" \;
    # The .app is a folder; ship it zipped beside the .dmg.
    if [ -d "$from/macos" ]; then
        (cd "$from/macos" && for app in *.app; do ditto -c -k --keepParent "$app" "$to/$app.zip"; done)
    fi
    "$ROOT/tools/package/checksums.sh" "$to"
    echo "packages in $to:" && ls -1 "$to"
}

# The Linux packages in a Debian 12 container (glibc 2.36), so they run on that and newer, with the
# container's own target folder and node_modules so the host's stay untouched. The host's GPG
# keyring is not in the container, so the checksums are signed here afterwards; the AppImage carries
# no embedded signature from a Docker run.
run_docker() {
    local image=openmixer-package
    docker build -t "$image" -f "$ROOT/tools/package/Dockerfile" "$ROOT/tools/package"
    docker run --rm \
        -v "$ROOT:/src" \
        -v openmixer-package-cargo:/usr/local/cargo/registry \
        -v openmixer-package-rustup:/usr/local/rustup \
        -v openmixer-package-node-modules:/src/crates/om-ui-tauri/web/node_modules \
        -e CARGO_TARGET_DIR=/src/target/docker \
        ${CARGO_BUILD_JOBS:+-e CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS"} \
        -e HOST_IDS="$(id -u):$(id -g)" \
        -e OPENMIXER_STEMS \
        "$image" bash -c 'unset OPENMIXER_GPG_KEY; tools/package.sh ${0:+--bundles "$0"}; status=$?;
            chown -R "$HOST_IDS" target/docker target/packages crates/om-ui-tauri/web/dist; exit $status' \
        "$BUNDLES"
}

main() {
    parse_args "$@"
    if [ "$DOCKER" = 1 ]; then
        run_docker
        "$ROOT/tools/package/checksums.sh" "$ROOT/target/packages/linux"
        return
    fi
    local os
    os="$(host_os)"
    build_web
    build_binary "$os"
    smoke_binary "$os"
    if stems_enabled; then stage_stems "$os"; fi
    appimage_signing "$os"
    bundle "$os"
    collect "$os"
}

main "$@"
