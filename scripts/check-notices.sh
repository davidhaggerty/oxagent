#!/usr/bin/env bash
# Third-party notices gate: the attribution file the desktop bundles ship must
# describe the tree they ship with. scripts/generate-notices.mjs reads the
# vendored three.js licenses from fixtures/vendor/three-r187, so a fixture or
# vendor path that moves without it fails here rather than inside a release
# build, where the same failure costs a full rebuild.
#
# cargo-about renders the Rust half and its text follows the renderer version,
# so only the pin the release workflow installs can prove the file is current.
set -euo pipefail
cd "$(dirname "$0")/.."

PINNED_CARGO_ABOUT="0.9.2"

if ! command -v cargo-about >/dev/null 2>&1; then
    echo "check-notices: cargo-about is not installed." >&2
    echo "  cargo install cargo-about --version $PINNED_CARGO_ABOUT --locked --features cli" >&2
    exit 1
fi

version="$(cargo about --version 2>/dev/null | awk 'NR==1 {print $2}')"
if [ "$version" != "$PINNED_CARGO_ABOUT" ]; then
    echo "check-notices: cargo-about $version is installed, not the pinned $PINNED_CARGO_ABOUT." >&2
    echo "  Rendered notice text follows the renderer, so another version cannot" >&2
    echo "  prove the shipped file is current." >&2
    echo "  cargo install cargo-about --version $PINNED_CARGO_ABOUT --locked --features cli --force" >&2
    exit 1
fi

if ! node scripts/generate-notices.mjs --check; then
    echo >&2
    echo "check-notices: the shipped notices do not match this tree." >&2
    echo "  Regenerate with: node scripts/generate-notices.mjs" >&2
    echo "  Review the diff in apps/oxagent-desktop-tauri/src/third-party-notices.txt." >&2
    echo "  A missing-file error means the generator reads a path this tree moved." >&2
    exit 1
fi
echo "check-notices: clean"
