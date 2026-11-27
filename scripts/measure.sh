#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Measure what the running hwpulsed costs: CPU, memory and wake-ups.
#
# Usage: scripts/measure.sh [seconds] [watch patterns...]
#
# Without patterns the daemon is measured idle (no subscriber). With
# patterns, `hwpulse watch` subscribes to them at 1 s for the whole run,
# like the panel would. Budget (docs/adr/0004-performance-rules.md):
# < 0.5 % of one core and < 12 MB RSS without NVIDIA metrics (ADR 0006).

set -euo pipefail
seconds="${1:-60}"
shift || true

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cli="$repo_root/target/release/hwpulse"
pid="$(pgrep -x hwpulsed || true)"
[[ -n "$pid" ]] || { echo "hwpulsed is not running" >&2; exit 1; }

ticks_per_second="$(getconf CLK_TCK)"
cpu_ticks() { awk '{print $14 + $15}' "/proc/$pid/stat"; }
switches() { awk '/^(voluntary|nonvoluntary)_ctxt_switches/ {s += $2} END {print s}' "/proc/$pid/status"; }
rss_kib() { awk '/^VmRSS/ {print $2}' "/proc/$pid/status"; }

watcher=""
if (($# > 0)); then
    "$cli" watch "$@" >/dev/null &
    watcher=$!
    trap 'kill "$watcher" 2>/dev/null || true' EXIT
    sleep 2 # let the subscription settle before measuring
fi

ticks_start="$(cpu_ticks)"
switches_start="$(switches)"
sleep "$seconds"
ticks_end="$(cpu_ticks)"
switches_end="$(switches)"

awk -v t0="$ticks_start" -v t1="$ticks_end" -v hz="$ticks_per_second" -v s="$seconds" \
    -v w0="$switches_start" -v w1="$switches_end" -v rss="$(rss_kib)" \
    -v mode="$([[ -n "$watcher" ]] && echo "subscribed: $*" || echo idle)" 'BEGIN {
    printf "mode:      %s\n", mode
    printf "duration:  %d s\n", s
    printf "cpu:       %.3f %% of one core\n", 100 * (t1 - t0) / hz / s
    printf "wake-ups:  %.1f per second\n", (w1 - w0) / s
    printf "rss:       %.1f MiB\n", rss / 1024
}'
