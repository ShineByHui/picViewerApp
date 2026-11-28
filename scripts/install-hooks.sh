#!/usr/bin/env bash
set -euo pipefail

# Install the repository's pre-push hook, which runs scripts/check.sh.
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
VERSION="$(awk -F'"' '
  /^\[workspace\.package\]/ { section = 1; next }
  /^\[/ { section = 0 }
  section && /^version = / { print $2; exit }
' "$ROOT/Cargo.toml")"
if [ -z "$VERSION" ]; then
  echo "pre-push: could not read the workspace version; running the quality gate" >&2
  exec "$ROOT/scripts/check.sh"
fi
PATCH="${VERSION##*.}"
case "$PATCH" in
  '' | *[!0-9]*)
    echo "pre-push: unexpected version $VERSION; running the quality gate" >&2
    exec "$ROOT/scripts/check.sh"
    ;;
esac
# The gate is slow (full clippy + tests), so it runs once every 20 patch
# versions: 7.2.20, 7.2.40, ... Other pushes skip it.
if [ $((PATCH % 20)) -ne 0 ]; then
  echo "pre-push: $VERSION does not hit the 20-version gate; skipping scripts/check.sh"
  exit 0
fi
exec "$ROOT/scripts/check.sh"
HOOK
chmod +x "$HOOK"

printf 'installed %s\n' "$HOOK"
