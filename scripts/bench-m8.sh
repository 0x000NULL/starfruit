#!/usr/bin/env bash
# The speed bench (the classic five's scripts/bench-m8.sh, for Starfruit's fields): `starfruit
# --bench` on each exit title, best of two runs. Each row plays its title from power-on through its
# input script (tests/input, the compat checkpoints' scripts) to its last checkpoint and must end
# on its pinned hash of the TV picture the bench takes each field (`N64::vi_output`). The core is
# deterministic, so the hash is the same on every machine.
#
# The gate is the frame queue (2026-10-13: N64 fields are lumpy, so the app runs emulation
# up to 2 fields ahead of a 59.94 Hz display), simulated from the measured field costs: field i
# (from 0) is shown at (i + 2) x 16.683 ms and may start only once field i - 2 has been shown, so
# at most 2 fields are banked; a field that finishes after it is shown is a miss (`queue` in
# starfruit-frontend/src/main.rs, which has a unit test). Pass, per row, on the better of
# its two runs (fewer misses, then more fps): misses_q2 = 0 and fps >= 59.94. The Q = 1 and 3
# counts, slack_q2 (the smallest margin at Q = 2), p50/p90/p99 and worst are reported, not gated.
#
#   scripts/bench-m8.sh ROMS [--rows sm64,oot,...]
#
# ROMS: the folder holding the exit carts (STARFRUIT_ROMS). The v1.0 gate is the six play rows
# (the default); `--rows` runs a subset, by name, and also takes the two title runs from power-on
# without input that M8 started with (sm64-title, oot-title).
#
# It builds the shipped profile first (`--profile dist`: fat LTO, one codegen unit) with the
# committed PGO profile, as release.yml does (scripts/pgo-flags.sh; it fails rather than build
# without it). STARFRUIT_PGO=0 builds without it: what the mobile apps run, so the A18 gate is
# measured that way. Never judge speed under `--release`. It reads the carts and writes nothing
# beside them. bash 3.2-safe (macOS's /bin/bash).
set -euo pipefail
roms="${1:?usage: scripts/bench-m8.sh ROMS [--rows a,b,...]}"
shift
want="sm64,oot,mk64,ge,sf64,pm"
if [ "${1:-}" = "--rows" ]; then
  want="${2:?--rows wants a comma-separated list}"
fi
cd "$(dirname "$0")/.."
if [ "${STARFRUIT_PGO:-1}" = 0 ]; then
  echo "PGO off (STARFRUIT_PGO=0)"
  cargo build --profile dist -p starfruit-frontend
  starfruit=target/dist/starfruit
else
  pgo=$(scripts/pgo-flags.sh)
  echo "PGO: $pgo"
  # Its own target directory: the flags differ, and switching would rebuild everything.
  RUSTFLAGS="${RUSTFLAGS:-} $pgo" cargo build --profile dist -p starfruit-frontend --target-dir target/pgo
  starfruit=target/pgo/dist/starfruit
fi
[ -x "$starfruit" ] || starfruit="$starfruit.exe"

# name | fields | input script ("-" for none) | cartridge | expected hash | what is on screen at the end
rows=(
  "sm64|3780|tests/input/sm64-play.toml|Super Mario 64 (USA).z64|1d717455fd05a45c|Super Mario 64: Mario jumps on the castle grounds"
  "oot|16200|tests/input/oot-start.toml|Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64|23950a735be59581|Ocarina of Time: Link under control in his house"
  "mk64|2700|tests/input/mk64-4p.toml|Mario Kart 64 (USA).z64|0a715c994c7bef67|Mario Kart 64: a four-player race, turning"
  "ge|4380|tests/input/ge-dam.toml|GoldenEye 007 (USA).z64|3a98c71f34eb3ee7|GoldenEye 007: Bond strafing on the Dam"
  "sf64|8460|tests/input/sf64-corneria.toml|Star Fox 64 (USA) (Rev 1).z64|8d9b7bd60ac317cc|Star Fox 64: Corneria, the radio"
  "pm|6720|tests/input/pm-prologue.toml|Paper Mario (USA).z64|f95371682ad7c290|Paper Mario: the castle party"
  "sm64-title|600|-|Super Mario 64 (USA).z64|5edc5ded6a47e2ac|Super Mario 64: the title (Mario's head)"
  "oot-title|1200|-|Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64|55f24dd70b3fef46|Ocarina of Time: the title"
)

fail=0
ran=0
for row in "${rows[@]}"; do
  IFS='|' read -r name fields script cart want_hash what <<<"$row"
  case ",$want," in
    *",$name,"*) ;;
    *) continue ;;
  esac
  ran=$((ran + 1))
  input=()
  if [ "$script" != "-" ]; then
    input=(--input "$script")
  fi
  best_miss=""
  best_fps=""
  best_p99=""
  best_slack=""
  echo "$name:"
  for run in 1 2; do
    line=$("$starfruit" --bench "$fields" ${input[@]+"${input[@]}"} "$roms/$cart")
    echo "  run $run: $line"
    got=${line##*hash=}
    if [ "$got" != "$want_hash" ]; then
      echo "  HASH MISMATCH ($what): got $got, want $want_hash"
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
if [ "$ran" -eq 0 ]; then
  echo "no rows match --rows $want (sm64 oot mk64 ge sf64 pm sm64-title oot-title)"
  exit 2
fi
exit $fail
