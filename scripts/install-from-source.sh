#!/usr/bin/env bash
set -euo pipefail

repo_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
app_dir="$repo_dir/apps/oxagent-desktop-tauri"
gateway="$repo_dir/target/release/oxagent"
config="$repo_dir/scripts/source-install.tauri.json"
target_dir="$repo_dir/target"

case "$(uname -s)" in
  Darwin) bundle=app ;;
  Linux) bundle=deb ;;
  MINGW*|MSYS*)
    bundle=nsis
    export npm_config_script_shell="$(cygpath -w /bin/bash)"
    gateway="$(cygpath -m "$gateway.exe")"
    config="$(cygpath -m "$config")"
    target_dir="$(cygpath -m "$target_dir")"
    ;;
  *) echo 'Use macOS, Linux, or Git Bash on Windows.' >&2; exit 1 ;;
esac

# Keep the gateway build and the bundler pointed at the same checkout.
export CARGO_TARGET_DIR="$target_dir"
export VITE_OXAGENT_UPDATER_ENABLED=false
cd "$app_dir"
npm ci
npm run web:build
cd "$repo_dir"
cargo build --locked --release -p oxagent
# Initialize a fresh profile; the packaging hook still validates it before staging.
"$gateway" config show > /dev/null

cd "$app_dir"
OXAGENT_GATEWAY_BINARY="$gateway" npm run build -- --bundles "$bundle" --no-sign --config "$config"

case "$bundle" in
  app)
    stage=$(mktemp -d "${TMPDIR:-/tmp}/oxagent-dmg.XXXXXX")
    trap 'rm -rf "$stage"' EXIT
    ditto "$CARGO_TARGET_DIR/release/bundle/macos/OxAgent.app" "$stage/OxAgent.app"
    ln -s /Applications "$stage/Applications"
    hdiutil create -ov -volname OxAgent -srcfolder "$stage" -format UDZO "$app_dir/OxAgent-local.dmg"
    printf '\nOpen %s and drag OxAgent to Applications.\n' "$app_dir/OxAgent-local.dmg"
    ;;
  deb) printf '\nInstall the .deb from %s/release/bundle/deb/.\n' "$CARGO_TARGET_DIR" ;;
  nsis) printf '\nRun the setup .exe from %s/release/bundle/nsis/.\n' "$CARGO_TARGET_DIR" ;;
esac
