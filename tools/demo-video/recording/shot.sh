#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# shot.sh NAME  -> screenshot of the private session into hl/shots/NAME.png
S=${HWPULSE_STUDIO:-/tmp/hwpulse-studio}
. $S/hl/env.sh
gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell/Screenshot \
  --method org.gnome.Shell.Screenshot.Screenshot false false "$S/shots/$1.png" >/dev/null
