#!/usr/bin/env bash
# The speed bench (the classic five's scripts/bench-m8.sh, for Starfruit's fields): `starfruit
# --bench` on each exit title, best of two runs. Each row runs from power-on for its pinned
# number of fields and must end on its pinned hash of the TV picture the bench takes each field
# (`N64::vi_output`, since 98fa5aa; with --framebuffer-picture it is tests/golden.toml [titles]'s
# framebuffer hash instead). The core is deterministic, so the hash is the same on every machine.
#
# The gate is the frame queue (2026-10-13: N64 fields are lumpy, so the app runs emulation
# up to 2 fields ahead of a 59.94 Hz display), simulated from the measured field costs: field i
# (from 0) is shown at (i + 2) x 16.683 ms and may start only once field i - 2 has been shown, so
# at most 2 fields are banked; a field that finishes after it is shown is a miss (`queue` in
# starfruit-frontend/src/main.rs, which has a unit test). Pass, per row, on the better of
# its two runs (fewer misses, then more fps): misses_q2 = 0 and fps >= 59.94. The Q = 1 and 3
# counts, slack_q2 (the smallest margin at Q = 2), p50/p90/p99 and worst are reported, not gated.
#
#   scripts/bench-m8.sh ROMS      # ROMS: the folder holding the exit carts (STARFRUIT_ROMS)
#
# It builds the shipped profile first (`--profile dist`: fat LTO, one codegen unit). Never judge
# speed under `--release`. It reads the carts and writes nothing beside them. bash 3.2-safe
# (macOS's /bin/bash).
set -euo pipefail
roms="${1:?usage: scripts/bench-m8.sh ROMS}"
cd "$(dirname "$0")/.."
cargo build --profile dist -p starfruit-frontend
starfruit=target/dist/starfruit
[ -x "$starfruit" ] || starfruit=target/dist/starfruit.exe

# fields | cartridge | expected hash | what is on screen at the end
rows=(
  "600|Super Mario 64 (USA).z64|5edc5ded6a47e2ac|Super Mario 64: the title (Mario's head)"
  "1200|Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64|55f24dd70b3fef46|Ocarina of Time: the title"
)

fail=0
for row in "${rows[@]}"; do
  IFS='|' read -r fields cart want what <<<"$row"
  best_miss=""
  best_fps=""
  best_p99=""
  best_slack=""
  for run in 1 2; do
    line=$("$starfruit" --bench "$fields" "$roms/$cart")
    echo "run $run: $line"
    got=${line##*hash=}
    if [ "$got" != "$want" ]; then
      echo "  HASH MISMATCH ($what): got $got, want $want"
      fail=1
    fi
    miss=$(sed -n 's/.* misses_q2=\([0-9]*\) .*/\1/p' <<<"$line")
    fps=$(sed -n 's/.* fps=\([0-9.]*\) .*/\1/p' <<<"$line")
    p99=$(sed -n 's/.* p99=\([0-9.]*\)ms.*/\1/p' <<<"$line")
    slack=$(sed -n 's/.* slack_q2=\(-*[0-9.]*\)ms.*/\1/p' <<<"$line")
    if [ -z "$best_miss" ] || [ "$miss" -lt "$best_miss" ] ||
      { [ "$miss" -eq "$best_miss" ] && awk -v a="$fps" -v b="$best_fps" 'BEGIN { exit !(a > b) }'; }; then
      best_miss=$miss
      best_fps=$fps
      best_p99=$p99
      best_slack=$slack
    fi
  done
  if [ "$best_miss" -eq 0 ] && awk -v f="$best_fps" 'BEGIN { exit !(f >= 59.94) }'; then
    echo "  PASS  $what: 0 misses at Q=2 (slack ${best_slack}ms), ${best_fps} fps, p99 ${best_p99}ms"
  else
    echo "  FAIL  $what: ${best_miss} misses at Q=2 (slack ${best_slack}ms), ${best_fps} fps (gate: 0 misses at Q=2, fps >= 59.94)"
    fail=1
  fi
done
exit $fail
