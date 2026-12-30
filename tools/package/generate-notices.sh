#!/usr/bin/env bash
# Regenerates THIRD-PARTY-NOTICES.txt from Cargo.lock (cargo-about) and
# crates/om-ui-tauri/web/package-lock.json (npm-notices.mjs). The legal guards job runs
# `--check` to make sure the committed file still matches both lockfiles.
#
#   tools/package/generate-notices.sh            # rewrite THIRD-PARTY-NOTICES.txt
#   tools/package/generate-notices.sh --check    # exit 1 if it is stale
#
# Needs cargo-about 0.9.x (`cargo install cargo-about --version 0.9.3 --locked`, or set
# CARGO_ABOUT=/path/to/cargo-about), Node (for the npm half) and the Rust workspace's
# Cargo.lock. Crates are read from the local registry with --offline, so no network is
# needed once cargo has fetched the workspace dependencies.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="$ROOT/THIRD-PARTY-NOTICES.txt"
CHECK=0
[ "${1:-}" = "--check" ] && CHECK=1
[ $# -le 1 ] || { echo "usage: tools/package/generate-notices.sh [--check]" >&2; exit 2; }

if [ -n "${CARGO_ABOUT:-}" ]; then
    ABOUT=("$CARGO_ABOUT")
elif command -v cargo-about >/dev/null 2>&1; then
    ABOUT=(cargo-about)
elif cargo about --version >/dev/null 2>&1; then
    ABOUT=(cargo about)
else
    echo "generate-notices: cargo-about is not installed (set CARGO_ABOUT or install cargo-about 0.9.3)" >&2
    exit 1
fi

command -v node >/dev/null 2>&1 || { echo "generate-notices: node is required for the npm notices" >&2; exit 1; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

{
    cat <<'EOF'
OpenMixer third-party notices
=============================

OpenMixer is free software under the GNU Affero General Public License version 3 only
(see LICENSE and NOTICE). This file lists the third-party components shipped in the
program and development tools, with their licence texts. The Rust section is generated
from Cargo.lock with cargo-about; the npm section from the web front end's lockfile.

Installers also contain prebuilt ONNX Runtime (MIT, Microsoft) with its LICENSE and
ThirdPartyNotices.txt under licenses/onnxruntime/ when stem separation is included.

EOF
    echo "================================================================================"
    echo "Rust crates (Cargo.lock, all targets and workspace features)"
    echo "================================================================================"
    echo
    "${ABOUT[@]}" generate --workspace --all-features --locked --offline --fail \
        --config "$ROOT/about.toml" "$ROOT/tools/package/about.hbs"
    echo
    echo "================================================================================"
    echo "JavaScript/npm packages (crates/om-ui-tauri/web/package-lock.json)"
    echo "================================================================================"
    echo
    node "$ROOT/tools/package/npm-notices.mjs" "$ROOT/crates/om-ui-tauri/web" 2>"$TMP/npm.log"
} >"$TMP/notices.txt"

if [ "$CHECK" = 1 ]; then
    if ! diff -u "$OUT" "$TMP/notices.txt" >"$TMP/diff.txt"; then
        echo "THIRD-PARTY-NOTICES.txt is stale; run tools/package/generate-notices.sh" >&2
        head -80 "$TMP/diff.txt" >&2
        exit 1
    fi
    echo "THIRD-PARTY-NOTICES.txt is current"
else
    cp "$TMP/notices.txt" "$OUT"
    echo "wrote $OUT ($(wc -l <"$OUT") lines, $(du -h "$OUT" | cut -f1))"
fi
cat "$TMP/npm.log" >&2
