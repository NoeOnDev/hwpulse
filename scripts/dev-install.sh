#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Install a development build for the current user only (no sudo):
# binaries in ~/.local/bin, the systemd user unit and the D-Bus activation
# file. The daemon then starts on demand the first time a client (the CLI,
# the extension, the app) talks to dev.hwpulse.Daemon.
#
# Usage: scripts/dev-install.sh [--uninstall]

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin_dir="$HOME/.local/bin"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
dbus_dir="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services"

if [[ "${1:-}" == "--uninstall" ]]; then
    systemctl --user stop hwpulsed.service 2>/dev/null || true
    rm -f "$bin_dir/hwpulsed" "$bin_dir/hwpulse" \
        "$unit_dir/hwpulsed.service" "$dbus_dir/dev.hwpulse.Daemon.service"
    systemctl --user daemon-reload
    echo "HwPulse development build removed."
    exit 0
fi

cargo build --release --locked -p hwpulsed -p hwpulse-cli --manifest-path "$repo_root/Cargo.toml"
mkdir -p "$bin_dir" "$unit_dir" "$dbus_dir"
install -m 0755 "$repo_root/target/release/hwpulsed" "$repo_root/target/release/hwpulse" "$bin_dir/"
sed "s|@BINDIR@|$bin_dir|g" "$repo_root/packaging/systemd/hwpulsed.service" >"$unit_dir/hwpulsed.service"
sed "s|@BINDIR@|$bin_dir|g" "$repo_root/packaging/dbus/dev.hwpulse.Daemon.service" \
    >"$dbus_dir/dev.hwpulse.Daemon.service"
systemctl --user daemon-reload
# Pick up a new binary if an older daemon is running.
systemctl --user try-restart hwpulsed.service

echo "Installed. Try: hwpulse watch"
