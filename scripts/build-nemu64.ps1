<#
.SYNOPSIS
  Build nemu64-test on Windows: runs scripts/build-nemu64.sh in a Linux container (rust image)
  through Docker Desktop, with the repo at /src and the tests directory at /tests, so the pinned
  nightly never lands in this machine's own rustup. Run scripts/fetch-tests.ps1 first. Run with
  pwsh.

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
$TestsDir = (Resolve-Path $TestsDir).Path
# The rustup home is a named volume, so the nightly is downloaded once.
docker run --rm -v "${root}:/src" -v "${TestsDir}:/tests" -v starfruit-rustup:/usr/local/rustup rust:1.89-bookworm sh /src/scripts/build-nemu64.sh /tests
if ($LASTEXITCODE) { throw "build-nemu64.sh failed ($LASTEXITCODE)" }
