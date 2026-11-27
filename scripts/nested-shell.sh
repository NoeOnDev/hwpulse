#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Try the extension in a nested GNOME Shell: a second shell in a window,
# isolated from the desktop session so nothing there changes.
#
#   - Its own session bus (dbus-run-session), with its own development
#     daemon; the installed daemon and the real shell never see it.
#   - Its own dconf database, data, config and state directories (in a
#     temporary directory removed on exit): enabling the extension or
#     changing its preferences there does not touch the real settings.
#   - A copy of the extension from the repository, which takes precedence
#     over the packaged one, and the development app for "Abrir HwPulse"
#     and the menu rows.
#
# GNOME Shell does not reload an extension's code, so after editing it,
# close the window and run the script again.
#
# Usage: scripts/nested-shell.sh [--size WIDTHxHEIGHT] [--sysroot DIR]
#   --size      screen size of the nested shell (default 1280x800); a low
#               height checks that the menu scrolls
#   --sysroot   read the hardware from a fixture (fixtures/<machine>)
#               instead of this machine
#
# Needs GNOME Shell 46 (from 47 on, --nested became --devkit).

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
uuid="hwpulse@hwpulse.dev"

if [[ "${1:-}" == "--inside" ]]; then
    # Second stage, inside the private session bus. The XDG directories
    # and the dconf profile already point to the temporary directory.
    work="$2" size="$3" sysroot="$4"
    gsettings set org.gnome.shell enabled-extensions "['$uuid']" 2>/dev/null || true
    daemon_args=()
    [[ -n "$sysroot" ]] && daemon_args=(--sysroot "$sysroot")
    "$repo_root/target/debug/hwpulsed" "${daemon_args[@]}" >"$work/daemon.log" 2>&1 &
    daemon=$!
    # The shell must not start before the daemon owns its name: the
    # extension would ask for it first and D-Bus would start the installed
    # daemon instead (then this one cannot take the name).
    if ! gdbus wait --session --timeout 20 dev.hwpulse.Daemon >/dev/null 2>&1; then
        echo "nested-shell: the development daemon did not start; see $work/daemon.log" >&3
        kill "$daemon" 2>/dev/null || true
        exit 1
    fi
    # Some sessions (Zorin OS) disable extensions while starting up, so
    # during the first minute enable it again whenever it is not running.
    (
        active() { gnome-extensions list --active 2>/dev/null | grep -qx "$uuid"; }
        for _ in $(seq 60); do
            sleep 1
            active || gnome-extensions enable "$uuid" 2>/dev/null || true
        done
        active || echo "nested-shell: the extension did not start; see $work/shell.log" >&3
    ) &
    enabler=$!
    status=0
    MUTTER_DEBUG_DUMMY_MODE_SPECS="$size" gnome-shell --nested --wayland >"$work/shell.log" 2>&1 || status=$?
    kill "$enabler" "$daemon" 2>/dev/null || true
    exit "$status"
fi

size="1280x800"
sysroot=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --size) size="$2"; shift 2 ;;
        --sysroot) sysroot="$(realpath "$2")"; shift 2 ;;
        *) echo "usage: $0 [--size WIDTHxHEIGHT] [--sysroot DIR]" >&2; exit 2 ;;
    esac
done
if [[ ! "$size" =~ ^[0-9]+x[0-9]+$ ]]; then
    echo "nested-shell: --size must look like 1280x800" >&2
    exit 2
fi
if [[ -n "$sysroot" && ! -d "$sysroot/sys" ]]; then
    echo "nested-shell: $sysroot has no sys/ directory (is it a fixture?)" >&2
    exit 2
fi

cargo build --quiet -p hwpulsed -p hwpulse-app --manifest-path "$repo_root/Cargo.toml"

work="$(mktemp -d "${TMPDIR:-/tmp}/hwpulse-nested.XXXXXX")"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/data/gnome-shell/extensions" "$work/data/applications" \
    "$work/data/glib-2.0/schemas" "$work/config" "$work/state"

# dconf database names become D-Bus object paths: letters and digits only.
echo "user-db:hwpulsenested" >"$work/dconf-profile"

cp -r "$repo_root/extension/$uuid" "$work/data/gnome-shell/extensions/"
glib-compile-schemas "$work/data/gnome-shell/extensions/$uuid/schemas"

sed "s|@BINDIR@/hwpulse-app|$repo_root/target/debug/hwpulse-app|" \
    "$repo_root/packaging/desktop/dev.hwpulse.HwPulse.desktop" \
    >"$work/data/applications/dev.hwpulse.HwPulse.desktop"
cp "$repo_root/packaging/gsettings/dev.hwpulse.HwPulse.gschema.xml" "$work/data/glib-2.0/schemas/"
glib-compile-schemas "$work/data/glib-2.0/schemas"

echo "nested-shell: starting GNOME Shell ($size); close its window to finish."
echo "nested-shell: logs in $work while it runs."
status=0
# The private bus logs every service it starts: to a file, not the
# terminal. The script's own messages go to fd 3, the terminal.
# The environment is set for the bus itself, not only for the shell:
# services it starts (dconf, which saves settings) must also use the
# temporary directories, or they would write to the real ones.
XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" \
    DCONF_PROFILE="$work/dconf-profile" \
    dbus-run-session -- "$0" --inside "$work" "$size" "$sysroot" 3>&2 >"$work/bus.log" 2>&1 || status=$?
if [[ $status -ne 0 ]]; then
    # Keep the logs to see what failed.
    trap - EXIT
    echo "nested-shell: GNOME Shell exited with status $status; logs kept in $work" >&2
fi
exit "$status"
