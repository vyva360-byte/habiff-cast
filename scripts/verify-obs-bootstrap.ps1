#requires -Version 7.0
<#
.SYNOPSIS
    Verify the OBS bridge (cast-obs) and dependency bootstrapper (cast-bootstrap).
.DESCRIPTION
    Runs the unit and integration suites for both crates. Exits non-zero on any failure.
#>
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    Write-Host '== cast-obs + cast-bootstrap test suites ==' -ForegroundColor Cyan
    cargo test -p cast-obs -p cast-bootstrap -- --nocapture
    if ($LASTEXITCODE -ne 0) {
        Write-Host 'VERIFY_OBS_BOOTSTRAP_FAILED' -ForegroundColor Red
        exit $LASTEXITCODE
    }
    Write-Host 'VERIFY_OBS_BOOTSTRAP_OK' -ForegroundColor Green
}
finally {
    Pop-Location
}
