#!/usr/bin/env sh
# Fetch the pinned test suites (scripts/tests-pin.txt) into TESTS_DIR (default
# $STARFRUIT_TESTS_DIR, else <repo>/tools/tests). Never committed, never redistributed.
#
#   krom/        PeterLemon/N64: only the test ROMs (.N64) and their reference pictures (.png)
#                under CPUTest, CP1, RSPTest, RDP, RDPTest (a sparse, blob-filtered git fetch:
#                the repository is 2.7 GB)
#   <name>/      every other suite: the commit's source tree
#
# Each suite records its commit in <name>/.starfruit-pin and is skipped when it matches.
# Needs git, curl, tar.
#
# usage: scripts/fetch-tests.sh [TESTS_DIR]
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TESTS_DIR="${1:-${STARFRUIT_TESTS_DIR:-$ROOT/tools/tests}}"
mkdir -p "$TESTS_DIR"

grep -v '^#' "$ROOT/scripts/tests-pin.txt" | while read -r name repo sha; do
    [ -n "$name" ] || continue
    dst="$TESTS_DIR/$name"
    if [ "$(cat "$dst/.starfruit-pin" 2>/dev/null)" = "$sha" ]; then
        echo "$name: cached at $sha"
        continue
    fi
    rm -rf "$dst"
    mkdir -p "$dst"
    if [ "$name" = krom ]; then
        git -C "$dst" init -q
        git -C "$dst" remote add origin "https://github.com/$repo"
        git -C "$dst" config core.sparseCheckout true
        for d in CPUTest CP1 RSPTest RDP RDPTest; do
            printf '/%s/**/*.N64\n/%s/**/*.png\n' "$d" "$d"
        done > "$dst/.git/info/sparse-checkout"
        git -C "$dst" fetch -q --depth 1 --filter=blob:none origin "$sha"
        git -C "$dst" -c advice.detachedHead=false checkout -q FETCH_HEAD
        rm -rf "$dst/.git"
    else
        curl -fsSL --retry 5 "https://codeload.github.com/$repo/tar.gz/$sha" | tar -xz -C "$dst" --strip-components=1
    fi
    echo "$sha" > "$dst/.starfruit-pin"
    echo "$name: fetched $repo@$sha"
done
