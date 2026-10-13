#!/usr/bin/env sh
# Build nemu64-test (thelemmy/nemu64-test, MIT; fetched by scripts/fetch-tests.sh) into
# $TESTS_DIR/nemu64/nemu64-test.z64. Never committed, never redistributed.
#
# Its own rust-toolchain.toml pins the nightly it needs (rustup installs it, with rust-src, on
# first use); the ROM is made by nust64 0.4.1 (MIT), installed under $TESTS_DIR/nust64. The build
# is skipped when $TESTS_DIR/nemu64/.starfruit-built holds the pinned commit. Linux (CI runs it
# directly; on Windows scripts/build-nemu64.ps1 runs it in a container). Needs rustup and a C
# toolchain for nust64's build.
#
# usage: scripts/build-nemu64.sh [TESTS_DIR]
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TESTS_DIR="${1:-${STARFRUIT_TESTS_DIR:-$ROOT/tools/tests}}"
TESTS_DIR="$(cd "$TESTS_DIR" && pwd)"
PIN="$(awk '$1 == "nemu64" { print $3 }' "$ROOT/scripts/tests-pin.txt")"
SRC="$TESTS_DIR/nemu64"
OUT="$SRC/nemu64-test.z64"

if [ "$(cat "$SRC/.starfruit-built" 2>/dev/null)" = "$PIN" ] && [ -f "$OUT" ]; then
    echo "nemu64-test: built at $PIN"
    exit 0
fi
[ "$(cat "$SRC/.starfruit-pin" 2>/dev/null)" = "$PIN" ] || { echo "nemu64-test: fetch it first (scripts/fetch-tests.sh)" >&2; exit 1; }

cargo +stable install nust64 --version 0.4.1 --locked --root "$TESTS_DIR/nust64" >/dev/null 2>&1 \
    || cargo +stable install nust64 --version 0.4.1 --locked --root "$TESTS_DIR/nust64"
export PATH="$TESTS_DIR/nust64/bin:$PATH"
export CARGO_TARGET_DIR="$TESTS_DIR/nemu64-target"
(cd "$SRC" && cargo run --release)
cp "$CARGO_TARGET_DIR/mips-nintendo64-none/release/n64-systemtest.z64" "$OUT"
echo "$PIN" > "$SRC/.starfruit-built"
echo "nemu64-test: built $OUT"
