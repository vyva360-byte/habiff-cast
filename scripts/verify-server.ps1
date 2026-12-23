#!/usr/bin/env pwsh
# HABIFF CAST — Phase 3 verification for the local overlay host.
# Builds overlays, runs cast-server tests, starts the debug server on :4880,
# and runs the HTTP+WS overlay smoke test. Cross-platform PowerShell 7.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
param([switch]$RequirePlaywright)
$server = $null
$logDir = [System.IO.Path]::GetTempPath()
$port = if ($env:CAST_VERIFY_PORT) { [int]$env:CAST_VERIFY_PORT } else { 4880 }

Push-Location $root
try {
    Write-Host '== 1/4 Validate overlay bundle =='
    node apps/overlays/scripts/validate.mjs
    if ($LASTEXITCODE -ne 0) { throw 'overlay validation failed' }

    Write-Host '== 2/4 Build overlay bundle =='
    node apps/overlays/scripts/build.mjs
    if ($LASTEXITCODE -ne 0) { throw 'overlay build failed' }

    Write-Host '== 3/4 cargo test -p cast-server =='
    cargo test -p cast-server
    if ($LASTEXITCODE -ne 0) { throw 'cast-server tests failed' }

    Write-Host '== 4/4 Launch cast-server and run smoke-overlays.mjs =='
    cargo build -p cast-server
    if ($LASTEXITCODE -ne 0) { throw 'cast-server build failed' }

    $binName = if ($IsWindows) { 'cast-server.exe' } else { 'cast-server' }
    $bin = Join-Path $root (Join-Path 'target/debug' $binName)
    if (-not (Test-Path $bin)) { throw "server binary not found: $bin" }

    $stdoutLog = Join-Path $logDir 'habiff-cast-server-verify.out.log'
    $stderrLog = Join-Path $logDir 'habiff-cast-server-verify.err.log'
    $server = Start-Process -FilePath $bin -ArgumentList @('--port', "$port") -PassThru -RedirectStandardOutput $stdoutLog -RedirectStandardError $stderrLog

    $healthy = $false
    $url = "http://127.0.0.1:$port/health"
    for ($attempt = 0; $attempt -lt 60; $attempt++) {
        try {
            $response = Invoke-WebRequest -Uri $url -TimeoutSec 1 -ErrorAction Stop
            if ($response.StatusCode -eq 200) { $healthy = $true; break }
        } catch {
            Start-Sleep -Milliseconds 250
        }
    }
    if (-not $healthy) {
        $errText = if (Test-Path $stderrLog) { Get-Content $stderrLog -Raw } else { '' }
        throw "cast-server did not become healthy at $url. stderr: $errText"
    }

    node scripts/smoke-overlays.mjs --url "http://127.0.0.1:$port" $(if ($RequirePlaywright) { '--require-playwright' })
    if ($LASTEXITCODE -ne 0) { throw 'overlay smoke test failed' }

    Write-Host 'VERIFY_SERVER_OK'
}
finally {
    if ($server -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
        try { $server.WaitForExit(3000) | Out-Null } catch { }
    }
    Pop-Location
}
