#!/usr/bin/env bash
set -euo pipefail

APP=${1:?usage: scripts/verify-macos-release.sh /path/to/OxAgent.app}
test -d "$APP"

# `codesign -dv` prints its identity to stderr, so a `| grep -q` reader closes the
# pipe on the first match and `pipefail` reports the writer's SIGPIPE (141) as a
# failure — a notarized bundle failing its own gate. Capture first, then match.
require_developer_id() {
  local target="$1" info
  info="$(codesign -dv --verbose=4 "$target" 2>&1)" || true
  case "$info" in
    *"Authority=Developer ID Application:"*) ;;
    *)
      echo "verify-macos-release: $target is not signed by a Developer ID Application identity" >&2
      exit 1
      ;;
  esac
}

codesign --verify --deep --strict --verbose=2 "$APP"
require_developer_id "$APP"
codesign --verify --strict --verbose=2 "$APP/Contents/Resources/resources/oxagent"
require_developer_id "$APP/Contents/Resources/resources/oxagent"
xcrun stapler validate "$APP"
spctl --assess --type execute --verbose=2 "$APP"
test -s "$APP/Contents/Resources/resources/LICENSE"
test -s "$APP/Contents/Resources/resources/SOURCE.txt"
test -s "$APP/Contents/Resources/resources/third-party-notices.txt"
echo "Developer ID, notarization, Gatekeeper, gateway signature, and source notices verified."
