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
exec "$(git rev-parse --show-toplevel)/scripts/check.sh"
HOOK
chmod +x "$HOOK"

printf 'installed %s\n' "$HOOK"
