#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Install a development build for the current user only (no sudo):
# binaries in ~/.local/bin, the systemd user unit, the D-Bus activation
# file and the GNOME Shell extension (linked to the repository, so edits
# apply after reloading GNOME Shell). The daemon then starts on demand the
# first time a client (the CLI, the extension, the app) talks to
# io.github.NoeOnDev.HwPulse.Daemon.
#
# Usage: scripts/dev-install.sh [--uninstall]

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin_dir="$HOME/.local/bin"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
dbus_dir="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services"
uuid="hwpulse@noeondev.github.io"
extension_src="$repo_root/extension/$uuid"
extension_dir="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$uuid"
apps_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
desktop_file="$apps_dir/io.github.NoeOnDev.HwPulse.desktop"
schemas_dir="${XDG_DATA_HOME:-$HOME/.local/share}/glib-2.0/schemas"
# Icons of the old process list's tools (ADR 0016), left by older versions.
icons_dir="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
old_icons_dir="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/status"
app_schema="io.github.NoeOnDev.HwPulse.gschema.xml"

if [[ "${1:-}" == "--uninstall" ]]; then
    # The extension stays enabled: a packaged copy with the same uuid (from
    # the .deb) takes over after GNOME Shell reloads.
    systemctl --user stop hwpulsed.service 2>/dev/null || true
    rm -f "$bin_dir/hwpulsed" "$bin_dir/hwpulse" "$bin_dir/hwpulse-app" "$desktop_file" \
        "$unit_dir/hwpulsed.service" "$dbus_dir/io.github.NoeOnDev.HwPulse.Daemon.service" "$extension_dir" \
        "$schemas_dir/$app_schema" "$old_icons_dir"/hwpulse-tool-*-symbolic.svg \
        "$icons_dir/scalable/apps/io.github.NoeOnDev.HwPulse.svg" \
        "$icons_dir/symbolic/apps/io.github.NoeOnDev.HwPulse-symbolic.svg"
    [[ -d "$schemas_dir" ]] && glib-compile-schemas "$schemas_dir"
    systemctl --user daemon-reload
    echo "HwPulse development build removed."
    exit 0
fi

cargo build --release --locked -p hwpulsed -p hwpulse-cli -p hwpulse-app \
    --manifest-path "$repo_root/Cargo.toml"
mkdir -p "$bin_dir" "$unit_dir" "$dbus_dir" "$apps_dir"
install -m 0755 "$repo_root/target/release/hwpulsed" "$repo_root/target/release/hwpulse" \
    "$repo_root/target/release/hwpulse-app" "$bin_dir/"
sed "s|@BINDIR@|$bin_dir|g" "$repo_root/packaging/desktop/io.github.NoeOnDev.HwPulse.desktop" >"$desktop_file"
# The icon of the app, in the user's icon theme.
for size in scalable symbolic; do
    mkdir -p "$icons_dir/$size/apps"
    install -m 0644 "$repo_root/packaging/icons/hicolor/$size/apps"/*.svg "$icons_dir/$size/apps/"
done
sed "s|@BINDIR@|$bin_dir|g" "$repo_root/packaging/systemd/hwpulsed.service" >"$unit_dir/hwpulsed.service"
sed "s|@BINDIR@|$bin_dir|g" "$repo_root/packaging/dbus/io.github.NoeOnDev.HwPulse.Daemon.service" \
    >"$dbus_dir/io.github.NoeOnDev.HwPulse.Daemon.service"
systemctl --user daemon-reload
# Pick up a new binary if an older daemon is running.
systemctl --user try-restart hwpulsed.service

glib-compile-schemas "$extension_src/schemas"
# Translations of the extension, next to its sources (not committed).
"$repo_root/scripts/extension-locale.sh" "$extension_src" || {
    [[ $? -eq 3 ]] || exit 1
    echo "Extension: without gettext its texts stay in English." >&2
}
# App settings, found by GLib in the user's data directory.
mkdir -p "$schemas_dir"
install -m 0644 "$repo_root/packaging/gsettings/$app_schema" "$schemas_dir/"
glib-compile-schemas "$schemas_dir"
rm -f "$old_icons_dir"/hwpulse-tool-*-symbolic.svg
mkdir -p "$(dirname "$extension_dir")"
if [[ -e "$extension_dir" && ! -L "$extension_dir" ]]; then
    echo "$extension_dir exists and is not a link to this repository; leaving it alone." >&2
else
    ln -sfn "$extension_src" "$extension_dir"
fi

echo "Installed. Try: hwpulse watch, or open HwPulse from the app menu."
if gnome-extensions info "$uuid" >/dev/null 2>&1; then
    echo "Extension: reload GNOME Shell (Alt+F2, r, Enter on X11) to apply changes."
else
    echo "Extension: reload GNOME Shell once (Alt+F2, r, Enter on X11; log out and in on Wayland),"
    echo "then enable it with: gnome-extensions enable $uuid"
fi
