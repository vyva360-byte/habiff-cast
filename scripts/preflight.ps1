#!/usr/bin/env pwsh
#requires -Version 7.0
<#
.SYNOPSIS
    Read-only local workstation preflight for HABIFF CAST.
.DESCRIPTION
    Checks the build toolchain (rustc, cargo, node, pnpm, wrangler, git, ffmpeg),
    the local broadcast rig (OBS Studio, BakkesMod SOS plugins) and the local
    ports used by the rig (4455 OBS WS v5, 49122 BakkesMod SOS, 4880 overlays,
    8889 MediaMTX WebRTC).
    Required tools missing => exit 1. Missing rig components are warnings only.
    Cross-platform PowerShell 7 (Windows rig checks report MISSING on other OS).
#>
param([switch]$Json)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot

function Get-FirstLine([string]$Text) {
    if (-not $Text) { return '' }
    return (($Text -split "`r?`n") | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1).Trim()
}

function Get-ToolInfo([string]$Name, [bool]$Required) {
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue
    if (-not $cmd) {
        return [pscustomobject]@{ component = $Name; status = if ($Required) { 'MISSING' } else { 'WARN' }; detail = 'not found on PATH' }
    }
    $detail = $cmd.Source
    try {
        $output = & $Name --version 2>&1 | Out-String
        $first = Get-FirstLine $output
        if ($first) { $detail = $first }
    } catch { }
    return [pscustomobject]@{ component = $Name; status = 'OK'; detail = $detail }
}

function Get-WranglerInfo {
    $cmd = Get-Command wrangler -ErrorAction SilentlyContinue
    if ($cmd) {
        $detail = 'wrangler (global)'
        try {
            $out = & wrangler --version 2>&1 | Out-String
            $first = Get-FirstLine $out
            if ($first) { $detail = "wrangler $first" }
        } catch { }
        return [pscustomobject]@{ component = 'wrangler'; status = 'OK'; detail = $detail }
    }
    try {
        Push-Location $repoRoot
        $out = & pnpm exec wrangler --version 2>&1 | Out-String
        $code = $LASTEXITCODE
    } catch { $out = ''; $code = 1 } finally { Pop-Location }
    if ($code -eq 0) {
        return [pscustomobject]@{ component = 'wrangler'; status = 'OK'; detail = "wrangler $(Get-FirstLine $out) (via pnpm exec; needed for Cloudflare deploys only)" }
    }
    return [pscustomobject]@{ component = 'wrangler'; status = 'WARN'; detail = 'not found (install for Cloudflare Workers deploys; public core does not need it)' }
}

function Test-TcpPort([int]$Port) {
    $client = [System.Net.Sockets.TcpClient]::new()
    try {
        $task = $client.ConnectAsync('127.0.0.1', $Port)
        if ($task.Wait(200)) { return $client.Connected }
        return $false
    } catch {
        return $false
    } finally {
        $client.Dispose()
    }
}

$rows = [System.Collections.Generic.List[object]]::new()
$requiredTools = @('rustc', 'cargo', 'node', 'pnpm', 'git')
foreach ($t in $requiredTools) { $rows.Add((Get-ToolInfo $t $true)) }
$rows.Add((Get-ToolInfo 'ffmpeg' $false))
$rows.Add((Get-WranglerInfo))

# --- Rig components (warnings only) ---
$obsPath = 'C:\Program Files\obs-studio\bin\64bit\obs64.exe'
$bakkesDir = if ($env:APPDATA) { Join-Path $env:APPDATA 'bakkesmod\bakkesmod\plugins' } else { '' }
if ($env:CAST_OBS_EXE) { $obsPath = $env:CAST_OBS_EXE }
if ($env:CAST_BAKKESMOD_PLUGINS) { $bakkesDir = $env:CAST_BAKKESMOD_PLUGINS }

if (Test-Path -LiteralPath $obsPath) {
    $rows.Add([pscustomobject]@{ component = 'OBS Studio (obs64.exe)'; status = 'OK'; detail = $obsPath })
} else {
    $rows.Add([pscustomobject]@{ component = 'OBS Studio (obs64.exe)'; status = 'WARN'; detail = "not at $obsPath (Windows rig component)" })
}

if ($bakkesDir -and (Test-Path -LiteralPath $bakkesDir)) {
    $sos = @(Get-ChildItem -LiteralPath $bakkesDir -Filter '*sos*' -ErrorAction SilentlyContinue)
    if ($sos.Count -gt 0) {
        $rows.Add([pscustomobject]@{ component = 'BakkesMod SOS plugin'; status = 'OK'; detail = ($sos | Select-Object -First 1).FullName })
    } else {
        $rows.Add([pscustomobject]@{ component = 'BakkesMod SOS plugin'; status = 'WARN'; detail = "no *sos* plugin found in $bakkesDir" })
    }
} else {
    $rows.Add([pscustomobject]@{ component = 'BakkesMod SOS plugin'; status = 'WARN'; detail = 'BakkesMod plugins folder not found (Windows rig component)' })
}

# --- Local ports (informational: OPEN means a service is listening now) ---
$ports = @(
    @{ port = 4455; label = 'OBS WebSocket v5' },
    @{ port = 49122; label = 'BakkesMod SOS' },
    @{ port = 4880; label = 'Habiff Cast overlays' },
    @{ port = 8889; label = 'MediaMTX WebRTC' }
)
foreach ($p in $ports) {
    $open = Test-TcpPort $p.port
    $rows.Add([pscustomobject]@{
        component = "Port $($p.port) ($($p.label))"
        status = if ($open) { 'OPEN' } else { 'CLOSED' }
        detail = if ($open) { 'listening on 127.0.0.1' } else { 'not listening (fine on a dev box)' }
    })
}

$hasRequiredMissing = @($rows | Where-Object { $_.component -in $requiredTools -and $_.status -ne 'OK' }).Count -gt 0
$ok = -not $hasRequiredMissing

if ($Json) {
    [pscustomobject]@{
        ok = $ok
        generated_at = [DateTime]::UtcNow.ToString('o')
        checks = $rows
    } | ConvertTo-Json -Depth 5
} else {
    Write-Host 'HABIFF CAST preflight (read-only)' -ForegroundColor Cyan
    $rows | Format-Table -AutoSize -Property component, status, detail
    if ($ok) {
        Write-Host 'PREFLIGHT_OK (required build tools present; rig warnings are expected off the broadcast PC)' -ForegroundColor Green
    } else {
        Write-Host 'PREFLIGHT_MISSING_REQUIRED_TOOLS' -ForegroundColor Red
    }
}

if (-not $ok) { exit 1 }
exit 0
