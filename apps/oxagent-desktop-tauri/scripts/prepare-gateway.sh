#!/bin/sh
set -eu

app_dir=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
repo_dir=$(CDPATH= cd -- "$app_dir/../.." && pwd)
# Windows executables carry the .exe suffix (npm scripts on Windows run under
# a git-bash/MSYS sh, so uname detects the environment).
gateway_name=oxagent
case "$(uname -s)" in
    CYGWIN*|MINGW*|MSYS*) gateway_name=oxagent.exe ;;
esac
target="$app_dir/src-tauri/resources/$gateway_name"
node "$repo_dir/scripts/prepare-release-resources.mjs"
preflight_gateway() {
    if ! "$1" config check; then
        echo "[prepare-gateway] BLOCKED: target profile failed new-binary config preflight" >&2
        echo "[prepare-gateway] Review the profile and run the new binary's config migrate --dry-run." >&2
        echo "[prepare-gateway] Migration requires explicit operator authorization; no config was changed." >&2
        return 1
    fi
}
stage_gateway() {
    preflight_gateway "$1"
    cp "$1" "$target"
    chmod +x "$target"
    case "${APPLE_SIGNING_IDENTITY:-}" in
        'Developer ID Application:'*)
            # The release workflow exports this identity on every platform, and
            # codesign exists only on macOS: a Linux or Windows staging run must
            # skip signing rather than die on a missing tool.
            if [ "$(uname -s)" = "Darwin" ] && command -v codesign > /dev/null 2>&1; then
                codesign --force --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$target"
            else
                echo "[prepare-gateway] codesign unavailable on this platform; staging the gateway unsigned" >&2
            fi
            ;;
    esac
}
if [ -n "${OXAGENT_GATEWAY_BINARY:-}" ]; then
    test -f "$OXAGENT_GATEWAY_BINARY"
    stage_gateway "$OXAGENT_GATEWAY_BINARY"
    exit 0
fi
# The gateway EMBEDS dist/ at ITS compile time (crates/gateway/src/http/web_ui.rs
# — the browser build served to paired phones). A reused release binary can
# therefore carry a web UI older than the dist being packaged: the Tauri window
# runs the fresh frontend while the phone runs whatever the binary was born
# with, and a frontend fix appears "still broken on mobile" with no build
# error anywhere.
#
# The test is content, not mtime: `npm run web:build` rewrites byte-identical
# assets with fresh timestamps on every run, so `dist/index.html -nt binary`
# was true every time and forced a full gateway rebuild on each packaging
# pass. A binary newer than every dist file compiled after that frontend;
# a rewritten dist is stale only when its fingerprint differs from the one
# the last gateway build here consumed (the stamp beside the binary).
dist_dir="$app_dir/dist"
dist_index="$dist_dir/index.html"
release_bin="$repo_dir/target/release/$gateway_name"
web_ui_stamp="$repo_dir/target/release/.oxagent-web-ui.sha256"
dist_fingerprint() {
    node -e 'const { createHash } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const root = process.argv[1];
const files = [];
(function walk(directory) {
  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) walk(full);
    else if (entry.isFile()) files.push(full);
  }
})(root);
files.sort();
const hash = createHash("sha256");
for (const file of files) {
  hash.update(path.relative(root, file));
  hash.update("\0");
  hash.update(fs.readFileSync(file));
  hash.update("\0");
}
process.stdout.write(hash.digest("hex"));' "$1"
}
embed_stale() {
    [ -f "$release_bin" ] || return 1
    [ -f "$dist_index" ] || return 1
    [ -z "$(find "$dist_dir" -type f -newer "$release_bin" -print -quit)" ] && return 1
    [ -f "$web_ui_stamp" ] || return 0
    [ "$(cat "$web_ui_stamp")" = "$(dist_fingerprint "$dist_dir")" ] || return 0
    # A binary newer than its stamp was rebuilt outside this script: its
    # embed is unverified until the next staging build records one.
    [ "$release_bin" -nt "$web_ui_stamp" ] && return 0
    return 1
}
record_web_ui_stamp() {
    [ -f "$dist_index" ] || return 0
    dist_fingerprint "$dist_dir" > "$web_ui_stamp"
}

# The binary's other input is the Rust tree it was compiled from: a source
# newer than the binary means reuse would package code the checkout no longer
# contains — the stale-gateway trap reached by building the app after editing
# Rust without a fresh cargo build (dist/ alone is unchanged, so embed_stale
# passes). mtime is sound for sources: git rewrites a file only when its
# content changes, so a sync that moves code moves timestamps, and unchanged
# sources stay older than a binary built from them.
source_stale() {
    [ -n "$(find "$repo_dir/crates" "$repo_dir/Cargo.toml" "$repo_dir/Cargo.lock" \
        -type f \( -name '*.rs' -o -name 'Cargo.toml' -o -name 'Cargo.lock' -o -name '*.sql' \) \
        -newer "$release_bin" -print -quit 2>/dev/null)" ]
}

# Dev mode: skip cargo build entirely
if [ -n "${OXAGENT_DEV_SKIP_BUILD:-}" ]; then
    echo "[prepare-gateway] OXAGENT_DEV_SKIP_BUILD is set; skipping cargo build"
    if [ ! -f "$target" ]; then
        echo "[prepare-gateway] ERROR: No gateway binary at $target"
        echo "[prepare-gateway] Run: cargo build --release -p oxagent"
        exit 1
    fi
    if embed_stale; then
        echo "[prepare-gateway] WARNING: dist/ carries a web UI that target/release/$gateway_name does not embed — the"
        echo "[prepare-gateway] phone's embedded web UI is STALE (the Tauri window still gets your"
        echo "[prepare-gateway] live frontend). Run 'cargo build --release -p oxagent' to refresh it."
    elif source_stale; then
        echo "[prepare-gateway] WARNING: Rust sources are newer than target/release/$gateway_name —"
        echo "[prepare-gateway] the gateway in use predates this checkout. Run"
        echo "[prepare-gateway] 'cargo build --release -p oxagent' to refresh it."
    fi
    preflight_gateway "$target"
    echo "[prepare-gateway] Using existing binary"
    exit 0
fi

# If a release binary already exists, copy it without rebuilding — unless its
# inputs have moved: the embedded web UI predating dist/ (embed_stale) or the
# compiled code predating the Rust sources (source_stale). Either way reuse
# would ship code the checkout no longer contains.
if [ -f "$release_bin" ] && ! embed_stale && ! source_stale; then
    # Print the binary's age, not just its existence: a silently-reused
    # weeks-old release build is the classic stale-gateway trap (the app
    # boots fine, then new features dead-end against the old process).
    binary_age=$(ls -l "$release_bin" | awk '{print $6, $7, $8}')
    echo "[prepare-gateway] Using existing release binary (built $binary_age — run 'cargo build --release -p oxagent' to refresh)"
    mkdir -p "$app_dir/src-tauri/resources"
    stage_gateway "$release_bin"
    exit 0
fi

if [ -f "$release_bin" ]; then
    if embed_stale; then
        echo "[prepare-gateway] dist/ changed since target/release/$gateway_name was built — rebuilding"
        echo "[prepare-gateway] so the embedded phone web UI matches this frontend build"
    else
        echo "[prepare-gateway] Rust sources are newer than target/release/$gateway_name — rebuilding"
        echo "[prepare-gateway] so the staged gateway matches this checkout"
    fi
fi
cargo build --release --manifest-path "$repo_dir/Cargo.toml" -p oxagent
record_web_ui_stamp
mkdir -p "$app_dir/src-tauri/resources"
stage_gateway "$release_bin"
