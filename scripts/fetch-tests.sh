#!/usr/bin/env sh
# Fetch the pinned test suites (scripts/tests-pin.txt) into TESTS_DIR (default
# $STARFRUIT_TESTS_DIR, else <repo>/tools/tests). Never committed, never redistributed.
#
#   krom/        PeterLemon/N64: only the test ROMs (.N64), their reference pictures (.png) and
#                the fonts the tests draw PASS/FAIL with (CPUTest/CPU/ADD/Font*.bin), under
#                CPUTest, CP1, RSPTest, RDP, RDPTest (a sparse, blob-filtered git fetch: the
#                repository is 2.7 GB)
#   <name>/      every other suite: the commit's source tree
#
# Each suite records its commit (and, for krom, the sparse spec's version) in
# <name>/.starfruit-pin and is skipped when it matches.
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
    marker="$sha"
    [ "$name" = krom ] && marker="$sha spec-3"
    if [ "$(cat "$dst/.starfruit-pin" 2>/dev/null)" = "$marker" ]; then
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
            printf '/%s/**/*.N64\n/%s/**/*.n64\n/%s/**/*.png\n' "$d" "$d" "$d"
        done > "$dst/.git/info/sparse-checkout"
        echo '/CPUTest/CPU/ADD/Font*.bin' >> "$dst/.git/info/sparse-checkout"
        git -C "$dst" fetch -q --depth 1 --filter=blob:none origin "$sha"
        git -C "$dst" -c advice.detachedHead=false checkout -q FETCH_HEAD
        rm -rf "$dst/.git"
    else
        curl -fsSL --retry 5 "https://codeload.github.com/$repo/tar.gz/$sha" | tar -xz -C "$dst" --strip-components=1
    fi
    echo "$marker" > "$dst/.starfruit-pin"
    echo "$name: fetched $repo@$sha"
done
