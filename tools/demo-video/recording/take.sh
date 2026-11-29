#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# take.sh NAME SECONDS JSFILE — records NAME.mp4 while the async JS body in
# JSFILE drives the private session.
S=${HWPULSE_STUDIO:-/tmp/hwpulse-studio}
. "$S/hl/env.sh"
name="$1" seconds="$2" js="$3"
out="$S/video/takes/$name.mp4"
rm -f "$out"
python3 "$S/rec.py" "$out" "$seconds" >"$S/video/takes/$name.log" 2>&1 &
rec=$!
for _ in $(seq 80); do grep -q 'recording node' "$S/video/takes/$name.log" 2>/dev/null && break; sleep 0.1; done
sleep 0.4
"$S/ev.sh" "(async () => { try { $(cat "$js") } catch (e) { console.error('take failed: ' + e); } })(); 1" >/dev/null
wait "$rec"
ffprobe -v error -show_entries stream=nb_frames,duration,pix_fmt -of csv=p=0 "$out"
