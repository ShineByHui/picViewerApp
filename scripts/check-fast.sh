#!/usr/bin/env bash
set -euo pipefail

# Fast gate: formatting plus a compile check across every target.
#
# This runs on every push (see scripts/install-hooks.sh). The expensive half of
# the gate — clippy with -D warnings and the full test suite — stays in
# scripts/check.sh and runs every 20 patch versions.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

step() {
  printf '\n==> %s\n' "$1"
}

# `cargo fmt` is not a build and rejects --offline; every cargo build command
# in this repository carries it because dependencies come from a local mirror.
step "cargo fmt --check"
cargo fmt --check

step "cargo check --all-targets"
cargo check --locked --offline --all-targets

printf '\nFast checks passed.\n'
