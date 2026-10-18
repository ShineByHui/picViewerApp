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
VERSION="$(sed -n 's/pub const APP_VERSION: &str = "\(.*\)";/\1/p' src/theme.rs | head -1)"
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

cp "$ROOT/target/release/picViewerApp" "$STAGE$PREFIX/bin/picViewerApp"
chmod +x "$STAGE$PREFIX/bin/picViewerApp"

# Reuse the macOS icon as a PNG for hicolor. The icon is optional: when no
# converter is available, drop it so the desktop entry still installs.
ICON_PNG="$STAGE$PREFIX/share/icons/hicolor/256x256/apps/$DESKTOP_ID.png"
if command -v sips >/dev/null 2>&1; then
  sips -s format png "$ROOT/assets/AppIcon.icns" --out "$ICON_PNG" >/dev/null 2>&1 || true
elif command -v convert >/dev/null 2>&1; then
  convert "$ROOT/assets/AppIcon.icns[0]" -resize 256x256 "$ICON_PNG" 2>/dev/null || true
fi
if [[ ! -f "$ICON_PNG" ]]; then
  echo "No icon converter found (install imagemagick for an icon); continuing"
fi

cat > "$STAGE$PREFIX/share/applications/$DESKTOP_ID.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=picViewerApp
Comment=Image viewer
Exec=$PREFIX/bin/picViewerApp %F
Icon=$DESKTOP_ID
Terminal=false
Categories=Graphics;Viewer;
MimeType=image/jpeg;image/png;image/gif;image/webp;image/svg+xml;image/bmp;image/tiff;image/heic;image/avif;image/jp2;
StartupWMClass=picViewerApp
DESKTOP

tar -C "$ROOT/dist" -czf "$STAGE.tar.gz" "$(basename "$STAGE")"
echo "Bundled $STAGE"
echo "Tarball  $STAGE.tar.gz"
