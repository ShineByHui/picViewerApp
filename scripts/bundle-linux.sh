#!/usr/bin/env bash
set -euo pipefail

# Build a Linux tarball layout with a desktop entry and icons.
#
# Usage:
#   ./scripts/bundle-linux.sh
#   PREFIX=/usr ./scripts/bundle-linux.sh
#
# Produces dist/picViewerApp-<version>-linux-<arch>/ containing the binary plus
# share/applications and share/icons, mirroring qView's dist/linux layout.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

PREFIX="${PREFIX:-/usr}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
ARCH="$(uname -m)"
STAGE="$ROOT/dist/picViewerApp-$VERSION-linux-$ARCH"
DESKTOP_ID="com.picviewerapp.PicViewerApp"

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "bundle-linux.sh must run on Linux" >&2
  exit 1
fi

cargo build --release --offline

rm -rf "$STAGE"
mkdir -p "$STAGE$PREFIX/bin"
mkdir -p "$STAGE$PREFIX/share/applications"
mkdir -p "$STAGE$PREFIX/share/icons/hicolor/256x256/apps"
mkdir -p "$STAGE$PREFIX/share/icons/hicolor/scalable/apps"

cp "$ROOT/target/release/picViewerApp" "$STAGE$PREFIX/bin/picViewerApp"
chmod +x "$STAGE$PREFIX/bin/picViewerApp"

install -m 644 "$ROOT/assets/icon.png" \
  "$STAGE$PREFIX/share/icons/hicolor/256x256/apps/$DESKTOP_ID.png"
install -m 644 "$ROOT/assets/icon.svg" \
  "$STAGE$PREFIX/share/icons/hicolor/scalable/apps/$DESKTOP_ID.svg"

sed "s|@EXEC@|$PREFIX/bin/picViewerApp|" "$ROOT/scripts/picviewerapp.desktop.in" \
  > "$STAGE$PREFIX/share/applications/$DESKTOP_ID.desktop"

tar -C "$ROOT/dist" -czf "$STAGE.tar.gz" "$(basename "$STAGE")"
echo "Bundled $STAGE"
echo "Tarball  $STAGE.tar.gz"
