#!/usr/bin/env bash
# Prints the rustc flag that applies the committed PGO profile (pgo/starfruit.profdata, trained
# by scripts/pgo-train.sh), for RUSTFLAGS: `RUSTFLAGS="$(scripts/pgo-flags.sh)" cargo build ...`.
# Fails (exit 1, saying why on stderr) when there is no profile or it was trained under another
# LLVM major version than the toolchain's: a desktop release must never be built unoptimised by
# accident. A profile that is merely stale (the code changed since it was trained) still applies
# and only loses some of its gain; results never depend on it (the core is deterministic).
#
# The mobile apps build starfruit-ffi with their own flags and do not use it (the A18 gate is
# measured without it: STARFRUIT_PGO=0 scripts/bench-m8.sh).
set -euo pipefail
cd "$(dirname "$0")/.."
if [ ! -f pgo/starfruit.profdata ] || [ ! -f pgo/LLVM ]; then
  echo "pgo-flags: no profile in pgo/ (run scripts/pgo-train.sh)" >&2
  exit 1
fi
have=$(rustc -vV | sed -n 's/^LLVM version: //p' | tr -d '\r')
want=$(tr -d '\r\n' < pgo/LLVM)
if [ -z "$have" ] || [ "${have%%.*}" != "${want%%.*}" ]; then
  echo "pgo-flags: the profile was trained under LLVM $want, the toolchain is LLVM ${have:-unknown}: run scripts/pgo-train.sh again" >&2
  exit 1
fi
p="$PWD/pgo/starfruit.profdata"
if command -v cygpath > /dev/null 2>&1; then
  p=$(cygpath -m "$p")
fi
echo "-Cprofile-use=$p"
