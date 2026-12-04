#!/bin/sh
# OxAgent CLI installer (macOS / Linux).
# Downloads the latest standalone `oxagent` binary from GitHub releases and
# installs it to a directory on your PATH (default: ~/.local/bin).
set -eu

REPO="davidhaggerty/oxagent"
INSTALL_DIR="${INSTALL_DIR:-${HOME}/.local/bin}"

echo "==> OxAgent CLI installer"

# Detect platform and map to a release asset name.
OS=$(uname -s)
ARCH=$(uname -m)
case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) ASSET="oxagent-aarch64-apple-darwin.tar.gz" ;;
      x86_64) ASSET="oxagent-x86_64-apple-darwin.tar.gz" ;;
      *) echo "ERROR: unsupported macOS architecture '$ARCH'"; exit 1 ;;
    esac
    ;;
  Linux)
    case "$ARCH" in
      x86_64|amd64|x64) ASSET="oxagent-x86_64-unknown-linux-gnu.tar.gz" ;;
      *) echo "ERROR: unsupported Linux architecture '$ARCH' (only x86_64 is published)"; exit 1 ;;
    esac
    ;;
  *)
    echo "ERROR: unsupported platform '$OS' (on Windows, use scripts/install-cli.ps1)"
    exit 1
    ;;
esac

echo "==> Fetching latest release..."
API_URL="https://api.github.com/repos/$REPO/releases/latest"
RELEASE_JSON=$(curl -fsSL "$API_URL")
VERSION=$(printf '%s' "$RELEASE_JSON" | grep -o '"tag_name": *"[^"]*"' | head -1 | sed 's/.*: *"//; s/"$//')
echo "==> Latest version: $VERSION"

ASSET_URL=$(printf '%s' "$RELEASE_JSON" \
  | grep -o '"browser_download_url": *"[^"]*"' \
  | sed 's/.*: *"//; s/"$//' \
  | grep -F "/$ASSET" | head -1)
if [ -z "$ASSET_URL" ]; then
  echo "ERROR: asset '$ASSET' not found in release $VERSION."
  echo "Available assets:"
  printf '%s' "$RELEASE_JSON" | grep -o '"name": *"[^"]*"' | sed 's/.*: *"//; s/"$//'
  exit 1
fi

TMPDIR=$(mktemp -d)
trap 'rm -rf "$TMPDIR"' EXIT

echo "==> Downloading $ASSET..."
curl -fSL --progress-bar "$ASSET_URL" -o "$TMPDIR/$ASSET"

mkdir -p "$INSTALL_DIR"
echo "==> Installing to $INSTALL_DIR/oxagent..."
tar -xzf "$TMPDIR/$ASSET" -C "$TMPDIR"
for notice in LICENSE SOURCE.txt third-party-notices.txt; do
  if [ ! -s "$TMPDIR/$notice" ]; then
    echo "ERROR: release archive is missing $notice."
    exit 1
  fi
done
mkdir -p "$INSTALL_DIR/oxagent-licenses"
for notice in LICENSE SOURCE.txt third-party-notices.txt; do
  mv "$TMPDIR/$notice" "$INSTALL_DIR/oxagent-licenses/$notice"
done
mv "$TMPDIR/oxagent" "$INSTALL_DIR/oxagent"
chmod +x "$INSTALL_DIR/oxagent"
echo "==> License and source notes: $INSTALL_DIR/oxagent-licenses"

if command -v oxagent >/dev/null 2>&1; then
  echo "==> Done. Run: oxagent --help"
else
  echo "==> Done. '$INSTALL_DIR' is not on your PATH."
  echo "    Add this to your shell profile (~/.zshrc or ~/.bashrc):"
  printf '    export PATH="%s:$PATH"\n' "$INSTALL_DIR"
  echo "    Then open a new terminal and run: oxagent --help"
fi
