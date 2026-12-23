#requires -Version 7.0
<#
.SYNOPSIS
    Verify the Habiff Cast soundboard (cast-audio) and hardware (cast-hardware) crates.
.DESCRIPTION
    Runs the unit and integration tests for both crates. On non-Windows hosts the
    rodio/CPAL audio backend and the Stream Deck HID / MIDI drivers are compiled
    out; the cross-platform logic, simulated backends and the Companion WebSocket
    bridge are fully exercised.
#>
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    Write-Host '== cast-audio tests ==' -ForegroundColor Cyan
    & cargo test -p cast-audio -- --nocapture
    if ($LASTEXITCODE -ne 0) { throw "cast-audio tests failed (exit $LASTEXITCODE)" }

    Write-Host '== cast-hardware tests ==' -ForegroundColor Cyan
    & cargo test -p cast-hardware -- --nocapture
    if ($LASTEXITCODE -ne 0) { throw "cast-hardware tests failed (exit $LASTEXITCODE)" }

    Write-Host 'cast-audio + cast-hardware verification passed.' -ForegroundColor Green
}
finally {
    Pop-Location
}
