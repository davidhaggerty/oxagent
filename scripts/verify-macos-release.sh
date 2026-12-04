#!/usr/bin/env bash
set -euo pipefail

APP=${1:?usage: scripts/verify-macos-release.sh /path/to/OxAgent.app}
test -d "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"
codesign -dv --verbose=4 "$APP" 2>&1 | grep -q '^Authority=Developer ID Application:'
codesign --verify --strict --verbose=2 "$APP/Contents/Resources/resources/oxagent"
codesign -dv --verbose=4 "$APP/Contents/Resources/resources/oxagent" 2>&1 |
  grep -q '^Authority=Developer ID Application:'
xcrun stapler validate "$APP"
spctl --assess --type execute --verbose=2 "$APP"
test -s "$APP/Contents/Resources/resources/LICENSE"
test -s "$APP/Contents/Resources/resources/SOURCE.txt"
test -s "$APP/Contents/Resources/resources/third-party-notices.txt"
echo "Developer ID, notarization, Gatekeeper, gateway signature, and source notices verified."
