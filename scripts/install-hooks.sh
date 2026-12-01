#!/usr/bin/env bash
set -euo pipefail

# Install the repository's pre-push hook.
#
# Every push runs scripts/check-fast.sh (format + compile); the full gate in
# scripts/check.sh (clippy + tests) additionally runs every 20 patch versions.
#
#   ./scripts/install-hooks.sh

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
HOOK="$(git rev-parse --git-common-dir)/hooks/pre-push"
mkdir -p "$(dirname "$HOOK")"

cat > "$HOOK" <<'HOOK'
#!/usr/bin/env bash
set -euo pipefail
ROOT="$(git rev-parse --show-toplevel)"

# Cheap enough for every push, and it catches the formatting/compile breakage
# that the 20-version cadence used to let through.
"$ROOT/scripts/check-fast.sh"

VERSION="$(awk -F'"' '
  /^\[workspace\.package\]/ { section = 1; next }
  /^\[/ { section = 0 }
  section && /^version = / { print $2; exit }
' "$ROOT/Cargo.toml")"
if [ -z "$VERSION" ]; then
  echo "pre-push: could not read the workspace version; running the full gate" >&2
  exec "$ROOT/scripts/check.sh"
fi
PATCH="${VERSION##*.}"
case "$PATCH" in
  '' | *[!0-9]*)
    echo "pre-push: unexpected version $VERSION; running the full gate" >&2
    exec "$ROOT/scripts/check.sh"
    ;;
esac
# clippy plus the full test suite is slow, so that half runs once every 20
# patch versions: 7.2.20, 7.2.40, ... Other pushes stop after the fast gate.
if [ $((PATCH % 20)) -ne 0 ]; then
  echo "pre-push: $VERSION skips the full gate; it runs every 20 patch versions"
  exit 0
fi
exec "$ROOT/scripts/check.sh"
HOOK
chmod +x "$HOOK"

printf 'installed %s\n' "$HOOK"
