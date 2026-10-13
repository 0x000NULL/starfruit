<#
.SYNOPSIS
  Build Starfruit's own test ROMs (tests/roms, MIT) on Windows: runs scripts/build-test-roms.sh
  in a Linux container (the image in scripts/rom-toolchain-pin.txt) through Docker Desktop, with
  the repo at /src and the tests directory at /tests. The first run builds libdragon's toolchain
  from source (about an hour) and caches it in <TestsDir>/libdragon. Commit tests/roms/bin after.
  Run with pwsh.

.PARAMETER TestsDir
  Defaults to $env:STARFRUIT_TESTS_DIR, else <repo>/tools/tests.
#>
[CmdletBinding()]
param(
    [string]$TestsDir
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $TestsDir) {
    $TestsDir = if ($env:STARFRUIT_TESTS_DIR) { $env:STARFRUIT_TESTS_DIR } else { Join-Path $root 'tools\tests' }
}
New-Item -ItemType Directory -Force $TestsDir | Out-Null
$TestsDir = (Resolve-Path $TestsDir).Path

$image = (Get-Content (Join-Path $root 'scripts\rom-toolchain-pin.txt') | Where-Object { $_ -like 'image *' }) -replace '^image ', ''
$packages = 'bzip2 ca-certificates file g++ gcc git libmpc-dev libmpfr-dev make texinfo wget zlib1g-dev patch xxd python3'
$inner = "export DEBIAN_FRONTEND=noninteractive && apt-get -qq update && apt-get -qq install -y --no-install-recommends $packages >/dev/null && git config --global --add safe.directory '*' && bash /src/scripts/build-test-roms.sh /tests"
docker run --rm -v "${root}:/src" -v "${TestsDir}:/tests" $image bash -c $inner
if ($LASTEXITCODE) { throw "build-test-roms.sh failed ($LASTEXITCODE)" }
