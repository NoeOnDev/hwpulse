#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Starts the recording session (English, dark, 1280x720) and opens the app.
S=${HWPULSE_STUDIO:-/tmp/hwpulse-studio}
touch "$S/hl/stop" 2>/dev/null; sleep 3; rm -f "$S/hl/stop"
cd "$S" || exit 1
(HWPULSE_LANGUAGE=en LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 setsid nohup ./studio.sh "$S/hl" "${1:-1280x720}" >"$S/hl-run.log" 2>&1 &)
sleep 3
for _ in $(seq 40); do [[ -e "$S/hl/env.sh" ]] && break; sleep 0.5; done
sleep 7
. "$S/hl/env.sh"
# No recording indicator in the panel while Mutter casts the screen.
"$S/ev.sh" "for (const k of ['screenSharing', 'screenRecording']) { const i = Main.panel.statusArea[k]; i.connect('notify::visible', () => { if (i.visible) i.hide(); }); i.hide(); } 1" >/dev/null
gnome-extensions list --active | tr '\n' ' '
(setsid nohup "$S/video/guard.sh" >/dev/null 2>&1 &)
