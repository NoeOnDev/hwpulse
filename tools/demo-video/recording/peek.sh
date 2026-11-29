#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# peek.sh NAME [SCALE%] — a scaled screenshot of the session for picking coordinates.
S=${HWPULSE_STUDIO:-/tmp/hwpulse-studio}
"$S/shot.sh" "peek-$1"
convert "$S/shots/peek-$1.png" -resize "${2:-70}%" "$S/shots/peek-$1-s.png"
