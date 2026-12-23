#!/usr/bin/env pwsh
# Verifies the Habiff Cast Director Deck: TypeScript typecheck, production
# Vite build, and the Rust shared command core tests.
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host '== habiff-cast-desktop: typecheck =='
pnpm --filter habiff-cast-desktop typecheck
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host '== habiff-cast-desktop: production build =='
pnpm --filter habiff-cast-desktop build
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

if (-not (Test-Path 'apps/desktop/dist/index.html')) {
    Write-Error 'apps/desktop/dist/index.html was not produced by the Vite build'
    exit 1
}

Write-Host '== habiff-cast-desktop: cargo test (command core) =='
cargo test -p habiff-cast-desktop -- --nocapture
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host 'VERIFY_DESKTOP_OK'
exit 0
