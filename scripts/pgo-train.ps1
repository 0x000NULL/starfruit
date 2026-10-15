# Trains the PGO profile (pgo/starfruit.profdata): scripts/pgo-train.sh under Git Bash, with the
# same arguments. By hand only (it needs the commercial carts).
#
#   pwsh -File scripts/pgo-train.ps1 D:\path\to\your\n64\carts [--rows sm64,oot,...] [--keep]
$ErrorActionPreference = 'Stop'
$bash = Join-Path $env:ProgramFiles 'Git\bin\bash.exe'
if (-not (Test-Path $bash)) { throw "Git Bash not found at $bash" }
$roms = ($args[0] -replace '\\', '/') -replace '^([A-Za-z]):', { '/' + $_.Groups[1].Value.ToLower() }
$rest = @($args | Select-Object -Skip 1)
& $bash (Join-Path $PSScriptRoot 'pgo-train.sh') $roms @rest
exit $LASTEXITCODE
