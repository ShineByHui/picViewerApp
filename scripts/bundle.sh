#!/usr/bin/env bash
set -euo pipefail

# One entry point for packaging on the current OS.
#
#   ./scripts/bundle.sh            # release build, no certificate needed
#   PROFILE=debug ./scripts/bundle.sh
#
# macOS   -> dist/picViewerApp.app (ad-hoc signed unless SIGN=0)
# Linux   -> dist/picViewerApp-<version>-linux-<arch>/ and .tar.gz
# Windows -> use scripts/bundle-windows.ps1 in PowerShell

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

case "$(uname -s)" in
  Darwin)
    exec "$ROOT/scripts/bundle-macos.sh"
    ;;
  Linux)
    exec "$ROOT/scripts/bundle-linux.sh"
    ;;
  MINGW*|MSYS*|CYGWIN*)
    echo "On Windows run: ./scripts/bundle-windows.ps1" >&2
    exit 1
    ;;
  *)
    echo "Unsupported platform: $(uname -s)" >&2
    exit 1
    ;;
esac
