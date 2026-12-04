#!/usr/bin/env bash
set -euo pipefail
BIN=${1:?usage: bash scripts/sign-macos-cli.sh /path/to/oxagent}
for name in APPLE_SIGNING_IDENTITY APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID; do
  if [ -z "${!name:-}" ]; then echo "Missing signing credential: $name" >&2; exit 1; fi
done
case "$APPLE_SIGNING_IDENTITY" in
  'Developer ID Application:'*) ;;
  *) echo "A Developer ID Application identity is required" >&2; exit 1 ;;
esac
temporary=$(mktemp -d)
trap 'rm -rf "$temporary"' EXIT
codesign --force --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$BIN"
codesign --verify --strict --verbose=2 "$BIN"
ditto -c -k --keepParent "$BIN" "$temporary/cli.zip"
xcrun notarytool submit "$temporary/cli.zip" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
spctl --assess --type execute --verbose=2 "$BIN"
