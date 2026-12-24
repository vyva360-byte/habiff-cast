#!/usr/bin/env pwsh
#requires -Version 7.0
<#
.SYNOPSIS
    Full verification gate for the public habiff-cast repository.
.DESCRIPTION
    Runs the license check, the whole Rust workspace test suite, pnpm typecheck
    and build for every JS package, and the overlay bundle validate + build.
    Prints a PASS/FAIL table with durations and exits non-zero on failure.
#>
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host 'cargo not found on PATH. Add $HOME/.cargo/bin (Linux) or %USERPROFILE%\.cargo\bin (Windows).' -ForegroundColor Red
    exit 1
}
$pnpmDir = Join-Path $HOME '.local/bin'
if ((Test-Path $pnpmDir) -and ($env:PATH -notlike "*$pnpmDir*")) { $env:PATH = "$pnpmDir$([IO.Path]::PathSeparator)$env:PATH" }

$steps = @(
    @{ name = 'license-check';        run = { node scripts/check-licenses.mjs } },
    @{ name = 'sidecar-bundle-tests'; run = { pwsh -NoProfile -File scripts/tests/Test-SidecarBundle.ps1 } },
    @{ name = 'cargo-test-workspace'; run = { cargo test --workspace } },
    @{ name = 'pnpm-typecheck';       run = { pnpm -r typecheck } },
    @{ name = 'pnpm-build';           run = { pnpm -r build } },
    @{ name = 'overlays-validate';    run = { node apps/overlays/scripts/validate.mjs } },
    @{ name = 'overlays-build';       run = { node apps/overlays/scripts/build.mjs } }
)

$results = [System.Collections.Generic.List[object]]::new()
Push-Location $repoRoot
$failed = $false
try {
    foreach ($step in $steps) {
        if ($failed) {
            $results.Add([pscustomobject]@{ Step = $step.name; Status = 'NOT_RUN'; Seconds = 0.0 })
            continue
        }
        Write-Host "== $($step.name) ==" -ForegroundColor Cyan
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $global:LASTEXITCODE = 0
        try {
            & $step.run
            $code = $LASTEXITCODE
        } catch {
            Write-Host $_.Exception.Message -ForegroundColor Red
            $code = 1
        }
        $sw.Stop()
        $status = if ($code -eq 0) { 'PASS' } else { 'FAIL' }
        if ($code -ne 0) { $failed = $true }
        $results.Add([pscustomobject]@{ Step = $step.name; Status = $status; Seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1) })
    }
}
finally {
    Pop-Location
}

Write-Host ''
$results | Format-Table -AutoSize
if ($failed) {
    Write-Host 'VERIFY_ALL_FAILED' -ForegroundColor Red
    exit 1
}
Write-Host 'VERIFY_ALL_OK' -ForegroundColor Green
exit 0
