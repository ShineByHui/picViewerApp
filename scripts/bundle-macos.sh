#!/usr/bin/env bash
set -euo pipefail

# Build a macOS .app bundle.
#
# No certificate is required: the default is an ad-hoc signature, which is
# enough to run the app locally and through `open`.
#
# Usage:
#   ./scripts/bundle-macos.sh                 # release, ad-hoc signed
#   PROFILE=debug ./scripts/bundle-macos.sh   # debug build
#   SIGN=0 ./scripts/bundle-macos.sh          # skip signing entirely
#   MAKE_ZIP=1 ./scripts/bundle-macos.sh      # also write the distribution zip
#   CODESIGN_IDENTITY="Developer ID Application: ..." ./scripts/bundle-macos.sh
#   NOTARIZE=1 CODESIGN_IDENTITY=... ./scripts/bundle-macos.sh
#
# Distribution signing/notarizing needs a Developer ID certificate in the login
# keychain and, for notarization, `xcrun notarytool` credentials stored as a
# keychain profile (see NOTARY_PROFILE below). Neither is needed for packaging.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

PROFILE="${PROFILE:-release}"
SIGN="${SIGN:-1}"
MAKE_ZIP="${MAKE_ZIP:-0}"
CODESIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
NOTARY_PROFILE="${NOTARY_PROFILE:-picviewer-notary}"
ENTITLEMENTS="$ROOT/scripts/entitlements.plist"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "bundle-macos.sh must run on macOS" >&2
  exit 1
fi

if [[ "$PROFILE" == "release" ]]; then
  cargo build --release --offline
else
  cargo build --offline
fi

APP="$ROOT/dist/picViewerApp.app"
BIN="$ROOT/target/$PROFILE/picViewerApp"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
BUNDLE_ID="com.picviewerapp.PicViewerApp"
MIN_MACOS="13.0"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/picViewerApp"
cp "$ROOT/assets/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
chmod +x "$APP/Contents/MacOS/picViewerApp"

# A PkgInfo file is still expected by some Launch Services paths.
printf 'APPL????' > "$APP/Contents/PkgInfo"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>PicViewerApp</string>
  <key>CFBundleExecutable</key><string>picViewerApp</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>PicViewerApp</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
  <key>LSEnvironment</key>
  <dict>
    <key>MallocLargeCache</key><string>0</string>
  </dict>
  <key>LSMinimumSystemVersion</key><string>$MIN_MACOS</string>
  <key>LSMultipleInstancesProhibited</key><true/>
  <key>NSDesktopFolderUsageDescription</key><string>picViewerApp needs access to your Desktop folder to open images stored there.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>picViewerApp needs access to your Documents folder to open images stored there.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>picViewerApp needs access to your Downloads folder to open images stored there.</string>
  <key>NSNetworkVolumesUsageDescription</key><string>picViewerApp needs access to network volumes to open images stored on SMB, AFP, and NFS shares.</string>
  <key>NSRemovableVolumesUsageDescription</key><string>picViewerApp needs access to removable volumes to open images stored there.</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Image</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.image</string>
        <string>public.svg-image</string>
        <string>com.compuserve.gif</string>
        <string>org.webmproject.webp</string>
        <string>public.heic</string>
        <string>public.avif</string>
        <string>public.jpeg-2000</string>
        <string>public.jpeg-xl</string>
      </array>
    </dict>
  </array>
</dict>
</plist>
PLIST

if [[ "$SIGN" == "0" ]]; then
  echo "Skipping codesign (SIGN=0)"
elif [[ "$CODESIGN_IDENTITY" == "-" ]]; then
  echo "Signing ad-hoc (set CODESIGN_IDENTITY to sign for distribution)"
  if ! codesign --force --options runtime --timestamp=none \
    --entitlements "$ENTITLEMENTS" --sign - "$APP" >/dev/null 2>&1; then
    echo "ad-hoc codesign failed; the app still runs unsigned" >&2
  fi
else
  echo "Signing with: $CODESIGN_IDENTITY"
  codesign --force --options runtime --timestamp \
    --entitlements "$ENTITLEMENTS" --sign "$CODESIGN_IDENTITY" "$APP"
  codesign --verify --deep --strict --verbose=2 "$APP"
  spctl --assess --type execute --verbose=2 "$APP" || \
    echo "spctl rejected the app (expected until it is notarized)"
fi

if [[ "${NOTARIZE:-0}" == "1" ]]; then
  if [[ "$CODESIGN_IDENTITY" == "-" ]]; then
    echo "NOTARIZE=1 requires a real CODESIGN_IDENTITY" >&2
    exit 1
  fi
  ZIP="$ROOT/dist/picViewerApp-$VERSION.zip"
  rm -f "$ZIP"
  ditto -c -k --keepParent "$APP" "$ZIP"
  xcrun notarytool submit "$ZIP" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$APP"
  rm -f "$ZIP"
  echo "Notarized and stapled $APP"
fi

# The DMG is the default release artifact, so the zip is opt-in. `--norsrc`
# drops the AppleDouble `._` entries that `ditto` would otherwise add.
if [[ "$MAKE_ZIP" == "1" ]]; then
  ZIP="$ROOT/dist/picViewerApp-$VERSION-macos.zip"
  rm -f "$ZIP"
  ditto -c -k --keepParent --norsrc "$APP" "$ZIP"
  echo "Zip     $ZIP"
fi

echo "Bundled $APP"
