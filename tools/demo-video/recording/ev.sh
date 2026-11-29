#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# ev.sh 'JS'  -> org.gnome.Shell.Eval in the private session
S=${HWPULSE_STUDIO:-/tmp/hwpulse-studio}
. $S/hl/env.sh
gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell --method org.gnome.Shell.Eval "$1"
