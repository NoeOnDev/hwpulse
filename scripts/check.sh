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

step "extension: settings schema"
glib-compile-schemas --strict --dry-run extension/hwpulse@hwpulse.dev/schemas
glib-compile-schemas --strict --dry-run packaging/gsettings

if command -v node >/dev/null 2>&1; then
    step "extension: JavaScript syntax and tests"
    for file in extension/hwpulse@hwpulse.dev/*.js; do
        node --check "$file"
    done
    node --test 'extension/tests/*.test.mjs'
else
    printf '\n(skipping extension JavaScript checks: node is not installed)\n'
fi

if cargo deny --version >/dev/null 2>&1; then
    step "cargo deny check"
    cargo deny check
else
    printf '\n(skipping cargo deny: install it with `cargo install --locked cargo-deny`)\n'
fi

printf '\nAll checks passed.\n'
