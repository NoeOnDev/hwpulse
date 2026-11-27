#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Full verification: formatting, lints (warnings are errors), tests and,
# when installed, dependency policy. Must pass before a change is done.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

step() { printf '\n==> %s\n' "$1"; }

step "cargo fmt --check"
cargo fmt --all --check

step "cargo lint"
cargo lint

step "cargo test"
cargo t

if cargo deny --version >/dev/null 2>&1; then
    step "cargo deny check"
    cargo deny check
else
    printf '\n(skipping cargo deny: install it with `cargo install --locked cargo-deny`)\n'
fi

printf '\nAll checks passed.\n'
