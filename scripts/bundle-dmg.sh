#!/usr/bin/env bash
set -euo pipefail

# Package the macOS app as a read-only compressed DMG with a drag-to-install
# Applications shortcut. No certificate and no third-party tools: hdiutil and
# ditto ship with macOS.
#
# Usage:
#   ./scripts/bundle-dmg.sh                  # build + sign via bundle-macos.sh, then DMG
#   SKIP_BUNDLE=1 ./scripts/bundle-dmg.sh    # reuse dist/picViewerApp.app as-is
#   PROFILE=debug ./scripts/bundle-dmg.sh    # debug build (forwarded)
#   SIGN=0 ./scripts/bundle-dmg.sh           # unsigned app (forwarded)
#   KEEP_APP=1 ./scripts/bundle-dmg.sh       # keep dist/picViewerApp.app afterwards
#
# Output: dist/picViewerApp-<version>-macos.dmg
#
# The staging bundle is removed after the DMG is written so Spotlight does not
# list a second copy of the app next to the one installed in /Applications.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "bundle-dmg.sh must run on macOS" >&2
  exit 1
fi

APP="$ROOT/dist/picViewerApp.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
DMG="$ROOT/dist/picViewerApp-$VERSION-macos.dmg"

if [[ "${SKIP_BUNDLE:-0}" == "1" ]]; then
  if [[ ! -d "$APP" ]]; then
    echo "SKIP_BUNDLE=1 but $APP does not exist; run bundle-macos.sh first" >&2
    exit 1
  fi
else
  "$ROOT/scripts/bundle-macos.sh"
fi

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/picviewer-dmg.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

# ditto preserves the signature and extended attributes; a plain cp -R can
# drop them and break Gatekeeper's assessment of the copied app.
ditto "$APP" "$STAGE/picViewerApp.app"
ln -s /Applications "$STAGE/Applications"

rm -f "$DMG"
hdiutil create -volname "picViewerApp" -srcfolder "$STAGE" -ov -format UDZO "$DMG"

if [[ "${KEEP_APP:-0}" == "1" ]]; then
  echo "Kept    $APP (KEEP_APP=1)"
else
  rm -rf "$APP"
  echo "Removed $APP (KEEP_APP=1 keeps it)"
fi

echo "DMG     $DMG"
