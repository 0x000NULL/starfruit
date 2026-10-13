<#
.SYNOPSIS
  Fetch the pinned test suites (scripts/tests-pin.txt) into TestsDir. The Windows twin of
  scripts/fetch-tests.sh (same layout and pins). Needs git and tar on PATH (both ship with
  Windows / Git for Windows). Run with pwsh.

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

foreach ($line in Get-Content (Join-Path $root 'scripts\tests-pin.txt')) {
    if ($line -match '^\s*(#|$)') { continue }
    $name, $repo, $sha = $line -split '\s+'
    $dst = Join-Path $TestsDir $name
    $pinFile = Join-Path $dst '.starfruit-pin'
    $marker = if ($name -eq 'krom') { "$sha spec-3" } else { $sha }
    if ((Test-Path $pinFile) -and ((Get-Content $pinFile -TotalCount 1).Trim() -eq $marker)) {
        Write-Host "${name}: cached at $sha"
        continue
    }
    if (Test-Path $dst) { Remove-Item -Recurse -Force $dst }
    New-Item -ItemType Directory -Force $dst | Out-Null
    if ($name -eq 'krom') {
        git -C $dst init -q
        git -C $dst remote add origin "https://github.com/$repo"
        git -C $dst config core.sparseCheckout true
        $patterns = @(foreach ($d in 'CPUTest', 'CP1', 'RSPTest', 'RDP', 'RDPTest') { "/$d/**/*.N64"; "/$d/**/*.n64"; "/$d/**/*.png" }) + '/CPUTest/CPU/ADD/Font*.bin'
        [System.IO.File]::WriteAllLines((Join-Path $dst '.git\info\sparse-checkout'), $patterns)
        git -C $dst fetch -q --depth 1 --filter=blob:none origin $sha
        if ($LASTEXITCODE) { throw "${name}: fetch failed" }
        git -C $dst -c advice.detachedHead=false checkout -q FETCH_HEAD
        if ($LASTEXITCODE) { throw "${name}: checkout failed" }
        Remove-Item -Recurse -Force (Join-Path $dst '.git')
    } else {
        $tgz = Join-Path ([System.IO.Path]::GetTempPath()) "starfruit-$name-$PID.tar.gz"
        Invoke-WebRequest -Uri "https://codeload.github.com/$repo/tar.gz/$sha" -OutFile $tgz -UseBasicParsing
        tar -xzf $tgz -C $dst --strip-components=1
        if ($LASTEXITCODE) { throw "${name}: extract failed" }
        Remove-Item $tgz
    }
    Set-Content -Path $pinFile -Value $marker -NoNewline
    Write-Host "${name}: fetched $repo@$sha"
}
