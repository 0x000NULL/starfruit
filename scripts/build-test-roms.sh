#!/usr/bin/env bash
# Build Starfruit's own test ROMs (tests/roms, MIT) into tests/roms/bin and write its MANIFEST.
# Run it after any change under tests/roms and commit the result.
#
# Linux only (on Windows, scripts/build-test-roms.ps1 runs this in a container). The SDK is
# libdragon (Unlicense) at the commit in scripts/rom-toolchain-pin.txt. Its toolchain (GCC,
# binutils, newlib) is built from source by libdragon's own tools/build-toolchain.sh the first
# time (about an hour) and cached, with libdragon's headers, libraries and tools, as
# $STARFRUIT_TESTS_DIR/libdragon/n64inst-<pin>.tar.gz.
#
# Needs: git, make, gcc, g++, texinfo, libmpc-dev, libmpfr-dev, zlib1g-dev, wget, bzip2, file, xxd.
#
# usage: scripts/build-test-roms.sh [TESTS_DIR]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TESTS_DIR="${1:-${STARFRUIT_TESTS_DIR:-$ROOT/tools/tests}}"
mkdir -p "$TESTS_DIR"
TESTS_DIR="$(cd "$TESTS_DIR" && pwd)"
PIN="$(awk '$1 == "libdragon" { print $2 }' "$ROOT/scripts/rom-toolchain-pin.txt")"

CACHE="$TESTS_DIR/libdragon"
TARBALL="$CACHE/n64inst-$PIN.tar.gz"
# N64_INST lives outside TESTS_DIR (which may be a Windows bind mount, bad at symlinks): the cache
# is a tarball, unpacked here on every run.
WORK="${TMPDIR:-/tmp}/starfruit-libdragon"
export N64_INST="$WORK/n64inst"
rm -rf "$WORK"
mkdir -p "$WORK" "$CACHE"

if [ -f "$TARBALL" ]; then
    tar -xzf "$TARBALL" -C "$WORK"
    echo "libdragon: cached at $PIN"
else
    SRC="$WORK/src"
    git clone --quiet https://github.com/DragonMinded/libdragon "$SRC"
    git -C "$SRC" checkout --quiet "$PIN"
    (cd "$SRC" && BUILD_PATH="$WORK/toolchain" ./tools/build-toolchain.sh)
    rm -rf "$WORK/toolchain" "$N64_INST/share/locale"
    (cd "$SRC" && ./build.sh)
    tar -czf "$TARBALL.part" -C "$WORK" n64inst
    mv "$TARBALL.part" "$TARBALL"
    echo "libdragon: built at $PIN"
fi

export PATH="$N64_INST/bin:$PATH"
ROMS="$ROOT/tests/roms"
BIN="$ROMS/bin"
mkdir -p "$BIN"
for dir in "$ROMS"/*/; do
    name="$(basename "$dir")"
    [ "$name" = bin ] && continue
    [ -f "$dir/Makefile" ] || continue
    make -C "$dir" clean >/dev/null
    make -C "$dir"
    cp "$dir/$name.z64" "$BIN/$name.z64"
    make -C "$dir" clean >/dev/null
done

# MANIFEST: the SHA-1 of every source that builds the ROMs, then of each ROM. own_roms_are_current
# (starfruit-test) fails when a source changes without a rebuild.
(
    cd "$ROOT"
    echo "# tests/roms: sources, then ROMs (scripts/build-test-roms.sh, libdragon $PIN)"
    find tests/roms -type f ! -path 'tests/roms/bin/*' ! -path '*/build/*' | LC_ALL=C sort | xargs sha1sum
    find tests/roms/bin -name '*.z64' | LC_ALL=C sort | xargs sha1sum
) > "$BIN/MANIFEST"
echo "tests/roms/bin:"
cat "$BIN/MANIFEST"
