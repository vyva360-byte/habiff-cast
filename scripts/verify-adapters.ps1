#!/usr/bin/env pwsh
# HABIFF CAST — verify the game telemetry adapters (PowerShell 7).
# Runs the full adapter test suite and a short 4-match telemetry flood.

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    Write-Host '==> cargo test -p cast-adapters' -ForegroundColor Cyan
    & cargo test -p cast-adapters -- --nocapture
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host '==> cast-fleet-sim (4 matches, 3 seconds)' -ForegroundColor Cyan
    & cargo run -q -p cast-adapters --bin cast-fleet-sim -- --matches 4 --seconds 3
    $simExit = $LASTEXITCODE
    if ($simExit -ne 0) {
        Write-Host 'Telemetry flood thresholds failed.' -ForegroundColor Red
        exit $simExit
    }
    Write-Host 'Adapters verified.' -ForegroundColor Green
}
finally {
    Pop-Location
}
exit 0
