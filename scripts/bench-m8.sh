#!/usr/bin/env bash
# The speed bench (the classic five's scripts/bench-m8.sh, for Starfruit's fields): `starfruit
# --bench` on each exit title, best of two runs. Each row runs from power-on for its pinned
# number of fields and must end on its pinned frame hash (tests/golden.toml [titles]; the core is
# deterministic, so the hash is the same on every machine). Gate, per row, on the better of its
# two runs: p99 <= 16.7 ms (the 99th percentile field time over fields 61..N) and fps >= 59.94
# (NTSC). worst and worst60 are reported, not gated. Until M8 this is a reading, not a gate.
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
  "600|Super Mario 64 (USA).z64|10fbe54ba83e3944|Super Mario 64: the title (Mario's head)"
  "1200|Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64|c1f0d03b3d90c673|Ocarina of Time: the title"
)

fail=0
for row in "${rows[@]}"; do
  IFS='|' read -r fields cart want what <<<"$row"
  best_p99=""
  best_fps=""
  for run in 1 2; do
    line=$("$starfruit" --bench "$fields" "$roms/$cart")
    echo "run $run: $line"
    got=${line##*hash=}
    if [ "$got" != "$want" ]; then
      echo "  HASH MISMATCH ($what): got $got, want $want"
      fail=1
    fi
    p99=$(sed -n 's/.* p99=\([0-9.]*\)ms.*/\1/p' <<<"$line")
    fps=$(sed -n 's/.* fps=\([0-9.]*\) .*/\1/p' <<<"$line")
    if [ -z "$best_p99" ] || awk -v a="$p99" -v b="$best_p99" 'BEGIN { exit !(a < b) }'; then
      best_p99=$p99
      best_fps=$fps
    fi
  done
  if awk -v p="$best_p99" -v f="$best_fps" 'BEGIN { exit !(p <= 16.7 && f >= 59.94) }'; then
    echo "  PASS  $what: p99 ${best_p99}ms, ${best_fps} fps"
  else
    echo "  FAIL  $what: p99 ${best_p99}ms, ${best_fps} fps (gate: p99 <= 16.7ms, fps >= 59.94)"
    fail=1
  fi
done
exit $fail
