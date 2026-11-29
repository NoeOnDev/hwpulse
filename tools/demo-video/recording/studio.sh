#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# One-off test harness: a headless, fully isolated GNOME Shell with the
# extension from the repository, the development daemon and app. Mirrors
# scripts/nested-shell.sh (own bus, dconf, XDG dirs and runtime dir) but
# draws to a virtual monitor instead of a window, so nothing shows up on
# the desktop. A helper extension turns on the shell's unsafe mode so the
# Eval and Screenshot D-Bus calls work inside this private session only.
#
# Usage: headless-shell.sh WORKDIR [SIZE] [SYSROOT]
# Stop it with: touch WORKDIR/stop
set -euo pipefail
repo_root=$(cd "$(dirname "$0")/../../.." && pwd)
uuid="hwpulse@noeondev.github.io"

if [[ "${1:-}" == "--inside" ]]; then
    work="$2" size="$3" sysroot="$4"
    [[ -n "${HWPULSE_LANGUAGE:-}" ]] && export LANGUAGE="$HWPULSE_LANGUAGE"
    gsettings set org.gnome.shell enabled-extensions "['$uuid', 'unsafe@test', 'user-theme@gnome-shell-extensions.gcampax.github.com']" || true
    gsettings set org.gnome.shell.extensions.user-theme name 'ZorinBlue-Dark' || true
    gsettings set org.gnome.desktop.interface gtk-theme 'ZorinBlue-Dark' || true
    gsettings set org.gnome.desktop.interface icon-theme 'ZorinBlue-Dark' || true
    gsettings set org.gnome.desktop.interface color-scheme 'prefer-dark' || true
    gsettings set org.gnome.desktop.interface font-name 'Inter 10' || true
    gsettings set org.gnome.shell disable-user-extensions false || true
    gsettings set org.gnome.desktop.interface enable-animations true || true
    daemon_args=()
    [[ -n "$sysroot" ]] && daemon_args=(--sysroot "$sysroot")
    /usr/bin/hwpulsed "${daemon_args[@]}" >"$work/daemon.log" 2>&1 &
    daemon=$!
    gdbus wait --session --timeout 20 io.github.NoeOnDev.HwPulse.Daemon
    {
        echo "export DBUS_SESSION_BUS_ADDRESS='$DBUS_SESSION_BUS_ADDRESS'"
        echo "export XDG_RUNTIME_DIR='$XDG_RUNTIME_DIR'"
        echo "export XDG_DATA_HOME='$XDG_DATA_HOME' XDG_CONFIG_HOME='$XDG_CONFIG_HOME'"
        echo "export XDG_STATE_HOME='$XDG_STATE_HOME' XDG_CACHE_HOME='$XDG_CACHE_HOME'"
        echo "export DCONF_PROFILE='$DCONF_PROFILE'"
        echo "export WAYLAND_DISPLAY=hwpulse-test GDK_BACKEND=wayland"
        echo "unset DISPLAY"
    } >"$work/env.sh"
    env -u DISPLAY gnome-shell --headless --wayland --no-x11 --virtual-monitor "$size" \
        --wayland-display hwpulse-test >"$work/shell.log" 2>&1 &
    shell=$!
    (
        active() { gnome-extensions list --active 2>/dev/null | grep -qx "$1"; }
        for _ in $(seq 60); do
            sleep 1
            for e in "$uuid" unsafe@test; do
                active "$e" || gnome-extensions enable "$e" 2>/dev/null || true
            done
        done
    ) &
    enabler=$!
    while [[ ! -e "$work/stop" ]] && kill -0 "$shell" 2>/dev/null; do sleep 0.5; done
    kill "$enabler" "$shell" "$daemon" 2>/dev/null || true
    wait "$shell" 2>/dev/null || true
    exit 0
fi

work="$1"
size="${2:-1280x800}"
sysroot="${3:-}"
rm -rf "$work"
mkdir -p "$work"
runtime="$(mktemp -d "${XDG_RUNTIME_DIR}/hwpulse-hl.XXXXXX")"
chmod 700 "$runtime"
real_runtime="$XDG_RUNTIME_DIR"
cleanup() {
    local mount
    for mount in "$runtime/doc" "$runtime/gvfs"; do
        if mountpoint -q "$mount" 2>/dev/null; then
            fusermount3 -u -z "$mount" 2>/dev/null || fusermount -u -z "$mount" 2>/dev/null || true
        fi
    done
    for _ in 1 2 3 4 5; do
        rm -rf --one-file-system "$runtime" 2>/dev/null || true
        [[ -e "$runtime" ]] || break
        sleep 0.2
    done
}
trap cleanup EXIT
sound=()
[[ -S "$real_runtime/pipewire-0" ]] && sound+=("PIPEWIRE_RUNTIME_DIR=$real_runtime")
[[ -S "$real_runtime/pulse/native" ]] && sound+=("PULSE_SERVER=unix:$real_runtime/pulse/native")
mkdir -p "$work/data/gnome-shell/extensions/unsafe@test" "$work/data/applications" \
    "$work/data/glib-2.0/schemas" "$work/config" "$work/state" "$work/cache" "$work/shots"
echo "user-db:hwpulsenested" >"$work/dconf-profile"

cp -r "$repo_root/extension/$uuid" "$work/data/gnome-shell/extensions/"
glib-compile-schemas "$work/data/gnome-shell/extensions/$uuid/schemas"
rm -rf "$work/data/gnome-shell/extensions/$uuid/locale"
[[ -d "${HWPULSE_LOCALE:-}" ]] && cp -r "$HWPULSE_LOCALE" "$work/data/gnome-shell/extensions/$uuid/locale"
cat >"$work/data/gnome-shell/extensions/unsafe@test/metadata.json" <<'EOF'
{"uuid": "unsafe@test", "name": "Test helper", "description": "Unsafe mode for the isolated test session", "shell-version": ["46"]}
EOF
cp "$(dirname "$0")/video/helper-extension.js" "$work/data/gnome-shell/extensions/unsafe@test/extension.js"
sed "s|@BINDIR@/hwpulse-app|/usr/bin/hwpulse-app|" \
    "$repo_root/packaging/desktop/io.github.NoeOnDev.HwPulse.desktop" \
    >"$work/data/applications/io.github.NoeOnDev.HwPulse.desktop"
cp -r "$repo_root/packaging/icons" "$work/data/icons"
cp "$repo_root/packaging/gsettings/io.github.NoeOnDev.HwPulse.gschema.xml" "$work/data/glib-2.0/schemas/"
glib-compile-schemas "$work/data/glib-2.0/schemas"

env XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" \
    XDG_CACHE_HOME="$work/cache" XDG_RUNTIME_DIR="$runtime" DCONF_PROFILE="$work/dconf-profile" \
    "${sound[@]}" \
    dbus-run-session -- "$0" --inside "$work" "$size" "$sysroot" >"$work/bus.log" 2>&1
