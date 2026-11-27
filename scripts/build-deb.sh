#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the hwpulse .deb (daemon, CLI, app, privileged service, GNOME Shell
# extension, systemd units and D-Bus files) into target/debian/.
#
# Requires: cargo install --locked cargo-deb

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

cargo build --release --locked --workspace --bins

# Files with install paths baked in.
generated="target/release/deb"
mkdir -p "$generated"
substitute() {
    sed -e "s|@BINDIR@|/usr/bin|g" -e "s|@LIBEXECDIR@|/usr/libexec/hwpulse|g" "$1" >"$generated/$(basename "$1")"
}
substitute packaging/systemd/hwpulsed.service
substitute packaging/systemd/hwpulse-privd.service
substitute packaging/dbus/dev.hwpulse.Daemon.service
substitute packaging/desktop/dev.hwpulse.HwPulse.desktop

cargo deb -p hwpulsed --no-build --locked "$@"
