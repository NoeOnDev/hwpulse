#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# guard.sh — while the private session lives, stops its ibus-daemon (it grew
# to 17 GiB in a headless session) and anything of it above 1.5 GiB.
S=${HWPULSE_STUDIO:-/tmp/hwpulse-studio}
. "$S/hl/env.sh"
while [[ -d "$XDG_RUNTIME_DIR" && ! -e "$S/hl/stop" ]]; do
    for pid in $(pgrep -u "$(id -u)"); do
        grep -qz "XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR" "/proc/$pid/environ" 2>/dev/null || continue
        comm=$(cat "/proc/$pid/comm" 2>/dev/null)
        rss=$(awk '/VmRSS/{print $2}' "/proc/$pid/status" 2>/dev/null)
        if [[ "$comm" == ibus-daemon ]] || (( ${rss:-0} > 1572864 )); then
            echo "$(date +%T) stopping $comm ($pid), rss ${rss:-0} kB" >>"$S/hl/guard.log"
            kill "$pid" 2>/dev/null
        fi
    done
    sleep 5
done
