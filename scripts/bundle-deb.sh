#!/usr/bin/env bash
set -euo pipefail
umask 022

# Build a Debian package from the release binary.
#
# Usage:
#   ./scripts/bundle-deb.sh
#   DEB_VERSION=7.1.2-2 ./scripts/bundle-deb.sh
#
# Produces dist/picviewerapp_<version>-1_<arch>.deb. Building needs dpkg-deb
# (and dpkg-shlibdeps for the dependency list) but no root privileges;
# installing the result needs `sudo apt install ./<package>.deb`.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "bundle-deb.sh must run on Linux" >&2
  exit 1
fi
if ! command -v dpkg-deb >/dev/null 2>&1; then
  echo "dpkg-deb not found; install dpkg first" >&2
  exit 1
fi

PKG="picviewerapp"
DESKTOP_ID="com.picviewerapp.PicViewerApp"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
DEB_VERSION="${DEB_VERSION:-$VERSION-1}"
ARCH="$(dpkg --print-architecture)"
MAINTAINER="${MAINTAINER:-$(git log -1 --format='%an <%ae>' 2>/dev/null || true)}"
MAINTAINER="${MAINTAINER:-picViewerApp contributors <noreply@example.com>}"
STAGE="$ROOT/dist/.deb-stage"
OUT="$ROOT/dist/${PKG}_${DEB_VERSION}_${ARCH}.deb"

cargo build --release --offline

rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/256x256/apps" \
  "$STAGE/usr/share/icons/hicolor/scalable/apps" \
  "$STAGE/usr/share/doc/$PKG"

install -m 755 target/release/picViewerApp "$STAGE/usr/bin/picViewerApp"
install -m 644 assets/icon.png \
  "$STAGE/usr/share/icons/hicolor/256x256/apps/$DESKTOP_ID.png"
install -m 644 assets/icon.svg \
  "$STAGE/usr/share/icons/hicolor/scalable/apps/$DESKTOP_ID.svg"
sed "s|@EXEC@|picViewerApp|" scripts/picviewerapp.desktop.in \
  > "$STAGE/usr/share/applications/$DESKTOP_ID.desktop"

# Libraries loaded with dlopen (Wayland/EGL/Vulkan backends) do not show up in
# the ELF dependency list, so name them explicitly.
SHLIBS=""
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
  SHLIB_DIR="$(mktemp -d)"
  mkdir -p "$SHLIB_DIR/debian"
  printf 'Source: %s\n\nPackage: %s\nArchitecture: any\n' "$PKG" "$PKG" \
    > "$SHLIB_DIR/debian/control"
  if SHLIB_OUT="$(cd "$SHLIB_DIR" && dpkg-shlibdeps -O -e"$STAGE/usr/bin/picViewerApp" 2>/dev/null)"; then
    SHLIBS="$(printf '%s\n' "$SHLIB_OUT" | sed -n 's/^shlibs:Depends=//p' | head -1)"
  fi
  rm -rf "$SHLIB_DIR"
fi
if [[ -z "$SHLIBS" ]]; then
  SHLIBS="libc6, libgcc-s1, libxcb1, libxkbcommon0, libxkbcommon-x11-0"
fi
for dep in libwayland-client0 libwayland-egl1 libegl1 libvulkan1; do
  case ", $SHLIBS," in
    *", $dep,"*) ;;
    *) SHLIBS="$SHLIBS, $dep" ;;
  esac
done

INSTALLED_SIZE="$(du -sk --exclude=DEBIAN "$STAGE" | cut -f1)"

cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: $PKG
Version: $DEB_VERSION
Architecture: $ARCH
Maintainer: $MAINTAINER
Installed-Size: $INSTALLED_SIZE
Depends: $SHLIBS
Recommends: xdg-utils, zenity | kdialog
Section: graphics
Priority: optional
Homepage: https://github.com/ShineByHui/picViewerApp
Description: fast image viewer built with Rust and GPUI
 A qView-style image viewer with static and animated images, SVG, HEIC, AVIF,
 JPEG XL and JP2 support, folder navigation, slideshow and image export.
CONTROL

cat > "$STAGE/usr/share/doc/$PKG/copyright" <<COPYRIGHT
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: picViewerApp
Source: https://github.com/ShineByHui/picViewerApp

Files: *
Copyright: 2026 picViewerApp contributors
License: GPL-3+
 This program is free software: you can redistribute it and/or modify it under
 the terms of the GNU General Public License as published by the Free Software
 Foundation, either version 3 of the License, or (at your option) any later
 version.
 .
 On Debian systems, the complete text of the GNU General Public License
 version 3 can be found in "/usr/share/common-licenses/GPL-3".
COPYRIGHT

{
  printf '%s (%s) unstable; urgency=medium\n\n' "$PKG" "$DEB_VERSION"
  printf '  * Release %s.\n\n' "$VERSION"
  printf ' -- %s  %s\n' "$MAINTAINER" "$(date -R)"
} | gzip -9n > "$STAGE/usr/share/doc/$PKG/changelog.Debian.gz"

(
  cd "$STAGE"
  find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums
)

dpkg-deb --root-owner-group -Zxz -z9 --build "$STAGE" "$OUT" >/dev/null
rm -rf "$STAGE"

echo "Package $OUT"
echo "Install with: sudo apt install $OUT"