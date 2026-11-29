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
glib-compile-schemas --strict --dry-run extension/hwpulse@noeondev.github.io/schemas
glib-compile-schemas --strict --dry-run packaging/gsettings

if command -v node >/dev/null 2>&1; then
    step "extension: JavaScript syntax and tests"
    for file in extension/hwpulse@noeondev.github.io/*.js; do
        node --check "$file"
    done
    node --test 'extension/tests/*.test.mjs'
else
    printf '\n(skipping extension JavaScript checks: node is not installed)\n'
fi

step "scripts and packaging"
for file in scripts/*.sh; do
    bash -n "$file"
done
for file in packaging/debian/*/postinst packaging/debian/*/prerm packaging/debian/*/postrm; do
    sh -n "$file"
done
# One version everywhere: the workspace, the extension and what it shows.
version="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
grep -q "\"version-name\": \"$version\"" extension/hwpulse@noeondev.github.io/metadata.json ||
    { echo "metadata.json: version-name is not $version" >&2; exit 1; }
metainfo="packaging/metainfo/io.github.NoeOnDev.HwPulse.metainfo.xml"
grep -q "<release version=\"$version\"" "$metainfo" ||
    { echo "$metainfo: no <release> for version $version" >&2; exit 1; }

if command -v appstreamcli >/dev/null 2>&1; then
    step "app metadata (AppStream)"
    appstreamcli validate --no-net "$metainfo"
else
    printf '\n(skipping the AppStream validation: appstream is not installed)\n'
fi

if command -v msgfmt >/dev/null 2>&1; then
    step "translations: catalogue syntax"
    for file in crates/hwpulse-i18n/po/*.po extension/po/*.po; do
        msgfmt --check -o /dev/null "$file"
    done
else
    printf '\n(skipping the msgfmt check of the catalogues: gettext is not installed)\n'
fi

if cargo deny --version >/dev/null 2>&1; then
    step "cargo deny check"
    cargo deny check
else
    printf '\n(skipping cargo deny: install it with `cargo install --locked cargo-deny`)\n'
fi

printf '\nAll checks passed.\n'
