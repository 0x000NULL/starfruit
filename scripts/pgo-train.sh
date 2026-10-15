#!/usr/bin/env bash
# Trains the PGO profile the desktop builds use (pgo/starfruit.profdata, applied through
# scripts/pgo-flags.sh by release.yml and bench-m8.sh). By hand only: it needs the
# commercial carts. It builds the player instrumented (`--profile dist`), plays the six bench rows
# exactly as bench-m8.sh does (each title from power-on through its input script) and our own
# ROMs headless (tests/roms/bin), and merges the counters with the toolchain's llvm-profdata
# (`rustup component add llvm-tools`), recording the LLVM version beside them (pgo/LLVM).
#
#   scripts/pgo-train.sh ROMS [--rows sm64,oot,...] [--keep]
#
# `--rows` plays a subset (sm64 oot mk64 ge sf64 pm own; default all) and `--keep` adds to the
# counters of an earlier run instead of building afresh, so the rows can be played in pieces;
# every run merges what it has. Retrain after large core changes or a toolchain LLVM update
# (pgo-flags.sh fails on a new LLVM major). It reads the carts and writes nothing beside them.
set -euo pipefail
roms="${1:?usage: scripts/pgo-train.sh ROMS [--rows a,b,...] [--keep]}"
shift
want="sm64,oot,mk64,ge,sf64,pm,own"
keep=0
while [ $# -gt 0 ]; do
  case "$1" in
    --rows) want="${2:?--rows wants a comma-separated list}"; shift 2 ;;
    --keep) keep=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
cd "$(dirname "$0")/.."

llvm=$(rustc -vV | sed -n 's/^LLVM version: //p' | tr -d '\r')
host=$(rustc -vV | sed -n 's/^host: //p' | tr -d '\r')
profdata="$(rustc --print sysroot | tr -d '\r')/lib/rustlib/$host/bin/llvm-profdata"
[ -x "$profdata" ] || profdata="$profdata.exe"
if [ ! -x "$profdata" ]; then
  echo "no llvm-profdata in the toolchain: rustup component add llvm-tools" >&2
  exit 2
fi
if ! "$profdata" --version | grep -q "LLVM version $llvm"; then
  echo "llvm-profdata is not the toolchain's LLVM $llvm" >&2
  exit 2
fi

dir=target/pgo-train
raw="$PWD/$dir/raw"
if command -v cygpath > /dev/null 2>&1; then
  raw=$(cygpath -m "$raw")
fi
if [ "$keep" = 0 ]; then
  rm -rf "$dir/raw"
  mkdir -p "$dir/raw"
  RUSTFLAGS="-Cprofile-generate=$raw" cargo build --profile dist -p starfruit-frontend --target-dir "$dir"
  # The build scripts ran instrumented too: only the player's runs count.
  rm -f "$dir/raw"/*.profraw
fi
bin="$dir/dist/starfruit"
[ -x "$bin" ] || bin="$bin.exe"

# name | fields | input script | cartridge (bench-m8.sh's six rows)
rows=(
  "sm64|3780|tests/input/sm64-play.toml|Super Mario 64 (USA).z64"
  "oot|16200|tests/input/oot-start.toml|Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64"
  "mk64|2700|tests/input/mk64-4p.toml|Mario Kart 64 (USA).z64"
  "ge|4380|tests/input/ge-dam.toml|GoldenEye 007 (USA).z64"
  "sf64|8460|tests/input/sf64-corneria.toml|Star Fox 64 (USA) (Rev 1).z64"
  "pm|6720|tests/input/pm-prologue.toml|Paper Mario (USA).z64"
)
for row in "${rows[@]}"; do
  IFS='|' read -r name fields script cart <<<"$row"
  case ",$want," in
    *",$name,"*) ;;
    *) continue ;;
  esac
  echo "$name: $("$bin" --bench "$fields" --input "$script" "$roms/$cart")"
done
case ",$want," in
  *",own,"*)
    for rom in hello cputest audiotest interlace; do
      echo "$rom"
      "$bin" --headless --frames 600 "tests/roms/bin/$rom.z64" > /dev/null
    done
    ;;
esac

mkdir -p pgo
"$profdata" merge -o pgo/starfruit.profdata "$dir/raw"/*.profraw
echo "$llvm" > pgo/LLVM
echo "pgo/starfruit.profdata ($(wc -c < pgo/starfruit.profdata) bytes, LLVM $llvm)"
