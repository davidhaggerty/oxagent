#!/bin/sh
set -eu

REPO="davidhaggerty/oxagent"
API_URL="https://api.github.com/repos/$REPO/releases/latest"

echo "==> OxAgent installer"
echo "==> Fetching latest release..."

# Detect platform
OS=$(uname -s)
ARCH=$(uname -m)

case "$OS" in
  Darwin)
    PLATFORM="macos"
    case "$ARCH" in
      arm64|aarch64) TARGET="aarch64" ;;
      x86_64) echo "Unsupported architecture: macOS releases currently require Apple Silicon"; exit 1 ;;
      *) echo "Unsupported architecture: $ARCH"; exit 1 ;;
    esac
    ;;
  Linux)
    PLATFORM="linux"
    case "$ARCH" in
      x86_64) TARGET="amd64" ;;
      aarch64) echo "Unsupported architecture: Linux releases currently require x86_64"; exit 1 ;;
      *) echo "Unsupported architecture: $ARCH"; exit 1 ;;
    esac
    ;;
  *)
    echo "Unsupported platform: $OS"
    exit 1
    ;;
esac

# Fetch latest release info
RELEASE_JSON=$(curl -fsSL "$API_URL")
VERSION=$(echo "$RELEASE_JSON" | grep -o '"tag_name": "[^"]*"' | head -1 | cut -d'"' -f4)

echo "==> Latest version: $VERSION"

# Find matching asset
case "$PLATFORM" in
  macos)
    PATTERN="\.dmg"
    ;;
  linux)
    PATTERN="\.AppImage"
    ;;
esac

ASSET_URL=$(echo "$RELEASE_JSON" | grep -o '"browser_download_url": "[^"]*"' | cut -d'"' -f4 | grep -i "$PATTERN" | head -1)

if [ -z "$ASSET_URL" ]; then
  echo "ERROR: No download asset found for $PLATFORM ($TARGET)"
  echo "Available assets:"
  echo "$RELEASE_JSON" | grep -o '"name": "[^"]*"' | cut -d'"' -f4
  exit 1
fi

ASSET_NAME=$(basename "$ASSET_URL")
TMPDIR=$(mktemp -d)
TMPFILE="$TMPDIR/$ASSET_NAME"

echo "==> Downloading $ASSET_NAME..."
curl -fSL --progress-bar "$ASSET_URL" -o "$TMPFILE"

case "$PLATFORM" in
  macos)
    echo "==> Installing to /Applications..."
    MOUNT_POINT=$(hdiutil attach "$TMPFILE" -nobrowse -quiet | awk 'END {print $NF}')
    APP_NAME=$(ls "$MOUNT_POINT" | grep '\.app$' | head -1)
    if [ -d "/Applications/$APP_NAME" ]; then
      echo "==> Removing existing /Applications/$APP_NAME"
      rm -rf "/Applications/$APP_NAME"
    fi
    cp -a "$MOUNT_POINT/$APP_NAME" /Applications/
    hdiutil detach "$MOUNT_POINT" -quiet
    echo "==> Installed /Applications/$APP_NAME"
    echo "==> Launch: open /Applications/$APP_NAME"
    ;;
  linux)
    INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
    mkdir -p "$INSTALL_DIR"
    INSTALL_PATH="$INSTALL_DIR/oxagent"
    echo "==> Installing to $INSTALL_PATH..."
    chmod +x "$TMPFILE"
    mv "$TMPFILE" "$INSTALL_PATH"
    echo "==> Installed $INSTALL_PATH"
    if ! echo "$PATH" | grep -q "$INSTALL_DIR"; then
      echo "==> Warning: $INSTALL_DIR is not in your PATH"
      echo "    Add this to your shell profile:"
      echo "    export PATH=\"$INSTALL_DIR:\$PATH\""
    fi
    echo "==> Launch: oxagent"
    ;;
esac

rm -rf "$TMPDIR"
echo "==> Done!"
