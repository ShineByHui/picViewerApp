#!/usr/bin/env bash
set -euo pipefail

# Render assets/icon.svg into assets/icon.png, assets/icon.ico and (on macOS)
# assets/AppIcon.icns.
#
# The SVG is the single source of truth for the app icon. Uses whichever SVG
# rasterizer is available: rsvg-convert, Inkscape, ImageMagick (`magick`), or
# macOS `sips`. Building the .icns also needs `iconutil` (macOS); the ICO packer
# needs `python3`. Windows uses scripts/make-icon.ps1 instead.
#
# Usage:
#   ./scripts/make-icon.sh

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SVG="$ROOT/assets/icon.svg"
ICON_PNG="$ROOT/assets/icon.png"
ICON_ICO="$ROOT/assets/icon.ico"
APP_ICON="$ROOT/assets/AppIcon.icns"
ICO_SIZES=(16 20 24 32 40 48 64 128 256)

if [[ ! -f "$SVG" ]]; then
  echo "missing $SVG" >&2
  exit 1
fi

RENDERER=""
for candidate in rsvg-convert inkscape magick; do
  if command -v "$candidate" >/dev/null 2>&1; then
    RENDERER="$candidate"
    break
  fi
done
if [[ -z "$RENDERER" ]] && command -v sips >/dev/null 2>&1; then
  RENDERER="sips"
fi
if [[ -z "$RENDERER" ]]; then
  echo "No SVG rasterizer found (install librsvg, Inkscape or ImageMagick)" >&2
  exit 1
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

render_png() {
  local size="$1" out="$2"
  case "$RENDERER" in
    rsvg-convert)
      rsvg-convert -w "$size" -h "$size" -o "$out" "$SVG"
      ;;
    inkscape)
      inkscape "$SVG" --export-type=png --export-filename="$out" \
        --export-width="$size" --export-height="$size" >/dev/null
      ;;
    magick)
      magick -background none -density 2400 "$SVG" -resize "${size}x${size}" "$out"
      ;;
    sips)
      sips -s format png --resampleHeightWidth "$size" "$size" "$SVG" --out "$out" >/dev/null
      ;;
  esac
}

for size in 16 20 24 32 40 48 64 128 256 512 1024; do
  render_png "$size" "$TMP/icon-$size.png"
done

cp "$TMP/icon-256.png" "$ICON_PNG"

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required to pack the .ico" >&2
  exit 1
fi
python3 -I - "$TMP" "$ICON_ICO" "${ICO_SIZES[@]}" <<'PY'
import struct
import sys
from pathlib import Path

tmp, out_path = Path(sys.argv[1]), Path(sys.argv[2])
sizes = [int(s) for s in sys.argv[3:]]
blobs = [(size, (tmp / f"icon-{size}.png").read_bytes()) for size in sizes]

offset = 6 + 16 * len(blobs)
directory = struct.pack("<HHH", 0, 1, len(blobs))
for size, blob in blobs:
    dimension = 0 if size >= 256 else size
    directory += struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32,
                             len(blob), offset)
    offset += len(blob)

out_path.write_bytes(directory + b"".join(b for _, b in blobs))
PY

if command -v iconutil >/dev/null 2>&1; then
  ICONSET="$TMP/AppIcon.iconset"
  mkdir -p "$ICONSET"
  cp "$TMP/icon-16.png" "$ICONSET/icon_16x16.png"
  cp "$TMP/icon-32.png" "$ICONSET/icon_16x16@2x.png"
  cp "$TMP/icon-32.png" "$ICONSET/icon_32x32.png"
  cp "$TMP/icon-64.png" "$ICONSET/icon_32x32@2x.png"
  cp "$TMP/icon-128.png" "$ICONSET/icon_128x128.png"
  cp "$TMP/icon-256.png" "$ICONSET/icon_128x128@2x.png"
  cp "$TMP/icon-256.png" "$ICONSET/icon_256x256.png"
  cp "$TMP/icon-512.png" "$ICONSET/icon_256x256@2x.png"
  cp "$TMP/icon-512.png" "$ICONSET/icon_512x512.png"
  cp "$TMP/icon-1024.png" "$ICONSET/icon_512x512@2x.png"
  iconutil -c icns "$ICONSET" -o "$APP_ICON"
  echo "Wrote $APP_ICON"
else
  echo "iconutil not found; skipping $APP_ICON"
fi

echo "Wrote $ICON_PNG (256 px preview)"
echo "Wrote $ICON_ICO (${ICO_SIZES[*]})"
