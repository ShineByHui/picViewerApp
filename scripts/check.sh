#!/usr/bin/env bash
set -euo pipefail

# Local quality gate: formatting, lints, feature-gated compile check and tests.
#
# CI is not scheduled for this project, so run this before pushing (or install
# it as a pre-push hook with scripts/install-hooks.sh).
#
# Every build command carries `--offline`: dependencies come from the local
# mirror, and without it cargo can stall on an index refresh. `cargo fmt` does
# not accept the flag (it is not a build), which is why it is the exception.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

step() {
  printf '\n==> %s\n' "$1"
}

step "cargo fmt --check"
cargo fmt --check

step "cargo clippy --all-targets -- -D warnings"
cargo clippy --locked --offline --all-targets -- -D warnings

step "cargo check --features snapshot --all-targets"
cargo check --locked --offline --features snapshot --all-targets

step "cargo test --workspace"
cargo test --locked --offline --workspace

printf '\nAll checks passed.\n'
