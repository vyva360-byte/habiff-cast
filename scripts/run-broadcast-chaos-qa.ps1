#!/usr/bin/env pwsh
#requires -Version 7.0
<#
.SYNOPSIS
    HABIFF CAST pre-launch broadcast chaos QA harness (blueprint Phase 6).
.DESCRIPTION
    Runs the go-live readiness gates and writes a timestamped JSON + Markdown
    report into -OutputDir:
      G1 telemetry_flood           4 concurrent matches, latency p99 < 15 ms, RSS < 120 MB
      G2 overtime_fsm_torture      mid-OT disconnect/reconnect/OT goal, clock never freezes
      G3 obs_drop_panic_drill      OBS reconnect + Panic Standby (<150 ms) drill
      G4 cloud_disconnect_resilience  local overlays + manual switching + offline license
      G5 replay_sidecar_hygiene    zero orphan sidecar processes + 5 rapid replay clips
      G6 report                    chaos-qa-<UTC>.json + chaos-qa-<UTC>.md
    Default flood length is 1800 s (30 minutes). Use -Quick for a 10 s smoke run.
.PARAMETER FloodSeconds
    Duration of the telemetry flood gate in seconds (default 1800).
.PARAMETER Quick
    Caps FloodSeconds at 10 for a fast local pass.
.PARAMETER OutputDir
    Directory for the JSON and Markdown reports (default reports/chaos-qa).
#>
param(
    [int]$FloodSeconds = 1800,
    [switch]$Quick,
    [string]$OutputDir = 'reports/chaos-qa'
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if ($Quick -and $FloodSeconds -gt 10) { $FloodSeconds = 10 }

$repoRoot = Split-Path -Parent $PSScriptRoot
$siblingPro = Join-Path (Split-Path -Parent $repoRoot) 'habiff-cast-pro'
$exeExt = if ($IsWindows) { '.exe' } else { '' }
$startedAt = [DateTime]::UtcNow
$gates = [System.Collections.Generic.List[object]]::new()
$spawnedPids = [System.Collections.Generic.List[int]]::new()

function Invoke-Cmd {
    param([scriptblock]$Block)
    $global:LASTEXITCODE = 0
    $out = & $Block 2>&1 | ForEach-Object { "$_" } | Out-String
    return [pscustomobject]@{ Output = $out; Code = $LASTEXITCODE }
}

function Get-LastJsonLine([string]$Text) {
    $lines = @($Text -split "`r?`n" | Where-Object { $t = $_.Trim(); $t.StartsWith('{') -and $t.EndsWith('}') })
    if ($lines.Count -eq 0) { return $null }
    try { return ($lines[-1].Trim() | ConvertFrom-Json) } catch { return $null }
}

function Get-PassedCount([string]$Text) {
    $total = 0
    foreach ($m in [regex]::Matches($Text, 'test result: ok\. (\d+) passed')) { $total += [int]$m.Groups[1].Value }
    return $total
}

function Get-OutputTail([string]$Text, [int]$Lines = 3) {
    return (($Text -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -Last $Lines) -join ' | ')
}

function Add-Gate {
    param([string]$Name, [string]$Status, [long]$Ms, [string]$Evidence, [hashtable]$Metrics = @{})
    $gates.Add([ordered]@{ name = $Name; status = $Status; duration_ms = $Ms; evidence = $Evidence; metrics = $Metrics })
    $color = switch ($Status) { 'PASS' { 'Green' } 'FAIL' { 'Red' } default { 'Yellow' } }
    Write-Host ("[{0}] {1} ({2} ms) - {3}" -f $Status, $Name, $Ms, $Evidence) -ForegroundColor $color
}

function Test-LoopbackPort([int]$Port) {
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

function Get-FreeLoopbackPort {
    for ($p = 14880; $p -le 14980; $p++) {
        try {
            $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $p)
            $listener.Start()
            $listener.Stop()
            return $p
        } catch { }
    }
    throw 'no free loopback port in 14880-14980'
}

Push-Location $repoRoot
try {
    # ---------------- G1: 4-Match Telemetry Flood ----------------
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $build = Invoke-Cmd { cargo build -q -p cast-adapters --bin cast-fleet-sim }
        if ($build.Code -ne 0) { throw "cargo build cast-fleet-sim failed: $(Get-OutputTail $build.Output)" }
        $simBin = Join-Path $repoRoot (Join-Path 'target/debug' "cast-fleet-sim$exeExt")
        if (-not (Test-Path $simBin)) { throw "cast-fleet-sim binary not found at $simBin" }
        $run = Invoke-Cmd { & $simBin --matches 4 --seconds $FloodSeconds }
        $metrics = Get-LastJsonLine $run.Output
        if (-not $metrics) { throw "no JSON metrics from cast-fleet-sim: $(Get-OutputTail $run.Output)" }
        $ok = ($run.Code -eq 0) -and [bool]$metrics.pass_latency -and [bool]$metrics.pass_memory
        $sw.Stop()
        $rssMb = [Math]::Round([double]$metrics.rss_kb / 1024, 1)
        $evidence = "4 matches x ${FloodSeconds}s; updates=$($metrics.updates); p50=$($metrics.p50_ms)ms; p99=$($metrics.p99_ms)ms; max=$($metrics.max_ms)ms; rss=${rssMb}MB (limits: p99<15ms, rss<120MB)"
        Add-Gate 'telemetry_flood' ($(if ($ok) { 'PASS' } else { 'FAIL' })) $sw.ElapsedMilliseconds $evidence @{
            matches = 4; seconds = $FloodSeconds; updates = $metrics.updates; p50_ms = $metrics.p50_ms; p99_ms = $metrics.p99_ms; max_ms = $metrics.max_ms; rss_kb = $metrics.rss_kb
        }
    } catch {
        if ($sw.IsRunning) { $sw.Stop() }
        Add-Gate 'telemetry_flood' 'FAIL' $sw.ElapsedMilliseconds $_.Exception.Message
    }

    # ---------------- G2: Overtime FSM Torture Test ----------------
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $t = Invoke-Cmd { cargo test -p cast-adapters --test chaos_ot_torture overtime_fsm_torture_mid_ot_disconnect_reconnect_and_ot_goal -- --nocapture }
        $passed = Get-PassedCount $t.Output
        $ok = ($t.Code -eq 0) -and ($passed -ge 1)
        $sw.Stop()
        $evidence = "overtime_fsm_torture_mid_ot_disconnect_reconnect_and_ot_goal passed=$passed (0:00 tie -> OvertimeCountUp -> 5s disconnect -> reconnect -> OT goal; clock never freezes, Roster Lock names hold)"
        if (-not $ok) { $evidence = "$evidence; tail: $(Get-OutputTail $t.Output)" }
        Add-Gate 'overtime_fsm_torture' ($(if ($ok) { 'PASS' } else { 'FAIL' })) $sw.ElapsedMilliseconds $evidence @{ passed = $passed }
    } catch {
        if ($sw.IsRunning) { $sw.Stop() }
        Add-Gate 'overtime_fsm_torture' 'FAIL' $sw.ElapsedMilliseconds $_.Exception.Message
    }

    # ---------------- G3: OBS Network Drop & Panic Drill ----------------
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $liveObs = Test-LoopbackPort 4455
        $mode = if ($liveObs) { 'live-obs-detected + mock-drill-suite' } else { 'simulated-obs mock-drill-suite' }
        $t = Invoke-Cmd { cargo test -p cast-obs -- --nocapture }
        $passed = Get-PassedCount $t.Output
        $ok = ($t.Code -eq 0) -and ($passed -ge 1)
        $sw.Stop()
        $evidence = "mode=$mode; cast-obs tests passed=$passed (auto-reconnect backoff <3s, Panic Standby Program cut <150ms, global audio buses preserved)"
        if (-not $ok) { $evidence = "$evidence; tail: $(Get-OutputTail $t.Output)" }
        Add-Gate 'obs_drop_panic_drill' ($(if ($ok) { 'PASS' } else { 'FAIL' })) $sw.ElapsedMilliseconds $evidence @{ mode = $mode; passed = $passed; obs_port_4455_open = $liveObs }
    } catch {
        if ($sw.IsRunning) { $sw.Stop() }
        Add-Gate 'obs_drop_panic_drill' 'FAIL' $sw.ElapsedMilliseconds $_.Exception.Message
    }

    # ---------------- G4: Cloud Disconnect Resilience (local plane) ----------------
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $server = $null
    try {
        $lic = Invoke-Cmd { cargo test -p cast-schema license }
        if ($lic.Code -ne 0) { throw "cast-schema license tests failed: $(Get-OutputTail $lic.Output)" }
        $srvTests = Invoke-Cmd { cargo test -p cast-server }
        if ($srvTests.Code -ne 0) { throw "cast-server tests failed: $(Get-OutputTail $srvTests.Output)" }
        $build = Invoke-Cmd { cargo build -q -p cast-server }
        if ($build.Code -ne 0) { throw "cargo build cast-server failed: $(Get-OutputTail $build.Output)" }

        $port = Get-FreeLoopbackPort
        $serverBin = Join-Path $repoRoot (Join-Path 'target/debug' "cast-server$exeExt")
        if (-not (Test-Path $serverBin)) { throw "cast-server binary not found at $serverBin" }
        $outLog = Join-Path ([IO.Path]::GetTempPath()) "habiff-cast-qa-server-$port.out.log"
        $errLog = Join-Path ([IO.Path]::GetTempPath()) "habiff-cast-qa-server-$port.err.log"
        $server = Start-Process -FilePath $serverBin -ArgumentList @('--port', "$port") -PassThru -RedirectStandardOutput $outLog -RedirectStandardError $errLog
        $spawnedPids.Add([int]$server.Id)

        $url = "http://127.0.0.1:$port"
        $healthy = $false
        for ($i = 0; $i -lt 40; $i++) {
            try {
                $resp = Invoke-WebRequest -Uri "$url/health" -TimeoutSec 1 -ErrorAction Stop
                if ($resp.StatusCode -eq 200) { $healthy = $true; break }
            } catch { Start-Sleep -Milliseconds 250 }
        }
        if (-not $healthy) { throw "cast-server did not become healthy at $url" }

        $smoke = Invoke-Cmd { node scripts/smoke-overlays.mjs --url $url }
        $smokeMode = if ($smoke.Output -match 'playwright not installed') { 'http+ws only (playwright not installed)' } elseif ($smoke.Output -match 'SMOKE_OVERLAYS_OK') { 'http+ws+playwright' } else { 'failed' }
        $smokeOk = ($smoke.Code -eq 0) -and ($smoke.Output -match 'SMOKE_OVERLAYS_OK')
        $licPassed = Get-PassedCount $lic.Output
        $srvPassed = Get-PassedCount $srvTests.Output
        $ok = $smokeOk -and ($licPassed -ge 1) -and ($srvPassed -ge 1)
        $sw.Stop()
        $evidence = "offline Ed25519 license tests passed=$licPassed; cast-server tests passed=$srvPassed (manual Preview->Take + touch PIN); local overlays served on :$port smoke ok ($smokeMode); cloud sync resync covered by habiff-cast-pro room-hub tests"
        if (-not $ok) { $evidence = "$evidence; smoke tail: $(Get-OutputTail $smoke.Output)" }
        Add-Gate 'cloud_disconnect_resilience' ($(if ($ok) { 'PASS' } else { 'FAIL' })) $sw.ElapsedMilliseconds $evidence @{
            license_passed = $licPassed; server_passed = $srvPassed; smoke_mode = $smokeMode; port = $port
        }
    } catch {
        if ($sw.IsRunning) { $sw.Stop() }
        Add-Gate 'cloud_disconnect_resilience' 'FAIL' $sw.ElapsedMilliseconds $_.Exception.Message
    } finally {
        if ($server -and -not $server.HasExited) {
            Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
            try { $server.WaitForExit(3000) | Out-Null } catch { }
        }
    }

    # ---------------- G5: Replay & Sidecar Hygiene ----------------
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $sidecar = Invoke-Cmd { cargo test -p cast-bootstrap sidecar_supervisor_leaves_zero_orphans -- --nocapture }
        $sidecarPassed = Get-PassedCount $sidecar.Output
        $sidecarOk = ($sidecar.Code -eq 0) -and ($sidecarPassed -ge 1)
        $sidecarText = if ($sidecarOk) { 'PASS' } else { 'FAIL' }

        $proStatus = 'SKIPPED'
        $proDetail = 'pro repository sibling not present'
        $proManifest = Join-Path $siblingPro 'packages/pro-plugin/Cargo.toml'
        if (Test-Path $proManifest) {
            $proTests = Invoke-Cmd { cargo test --manifest-path $proManifest five_rapid_event_tagged_clips_zero_failures -- --nocapture }
            $proPassed = Get-PassedCount $proTests.Output
            $tmpOut = Join-Path ([IO.Path]::GetTempPath()) ("habiff-cast-qa-replay-" + [Guid]::NewGuid().ToString('N'))
            $proCli = Invoke-Cmd { cargo run -q --manifest-path $proManifest --bin cast-replay-worker -- --mock --demo-events --output-dir $tmpOut }
            $cliJson = Get-LastJsonLine $proCli.Output
            $proOk = ($proTests.Code -eq 0) -and ($proPassed -ge 1) -and ($proCli.Code -eq 0) -and $cliJson -and ([int]$cliJson.ready -eq 5) -and ([int]$cliJson.failed -eq 0)
            $proStatus = if ($proOk) { 'PASS' } else { 'FAIL' }
            if ($cliJson) {
                $proDetail = "pro replay tests passed=$proPassed; CLI mock planned=$($cliJson.planned) ready=$($cliJson.ready) failed=$($cliJson.failed) (5 rapid event-tagged clips, zero Failed)"
            } else {
                $proDetail = "pro replay tests passed=$proPassed; CLI output: $(Get-OutputTail $proCli.Output)"
            }
            Remove-Item -Recurse -Force $tmpOut -ErrorAction SilentlyContinue
        }

        $ok = $sidecarOk -and ($proStatus -ne 'FAIL')
        $sw.Stop()
        $evidence = "sidecar zero-orphan test=$sidecarText (passed=$sidecarPassed); pro_replay=$proStatus ($proDetail)"
        Add-Gate 'replay_sidecar_hygiene' ($(if ($ok) { 'PASS' } else { 'FAIL' })) $sw.ElapsedMilliseconds $evidence @{
            sidecar_orphans = $sidecarText; pro_replay = $proStatus
        }
    } catch {
        if ($sw.IsRunning) { $sw.Stop() }
        Add-Gate 'replay_sidecar_hygiene' 'FAIL' $sw.ElapsedMilliseconds $_.Exception.Message
    }
}
finally {
    ## Clean up any child process this harness started that is still alive.
    $cleaned = 0
    foreach ($pidValue in $spawnedPids) {
        $proc = Get-Process -Id $pidValue -ErrorAction SilentlyContinue
        if ($proc) {
            Stop-Process -Id $pidValue -Force -ErrorAction SilentlyContinue
            $cleaned += 1
        }
    }
    Pop-Location
}

# ---------------- G6: Readiness Report ----------------
$failedGates = @($gates | Where-Object { $_.status -eq 'FAIL' })
$overallReady = $failedGates.Count -eq 0
$overall = if ($overallReady) { 'READY' } else { 'NOT_READY' }
$stamp = $startedAt.ToString('yyyyMMdd-HHmmss')
$outRoot = if ([IO.Path]::IsPathRooted($OutputDir)) { $OutputDir } else { Join-Path $repoRoot $OutputDir }
New-Item -ItemType Directory -Force -Path $outRoot | Out-Null

$gitCommit = ''
try {
    $g = Invoke-Cmd { git rev-parse --short HEAD }
    if ($g.Code -eq 0) { $gitCommit = $g.Output.Trim() }
} catch { }

$totalMs = 0
foreach ($g in $gates) { $totalMs += [long]$g.duration_ms }

$report = [ordered]@{
    generated_at = $startedAt.ToString('o')
    host = [Environment]::MachineName
    platform = [Environment]::OSVersion.VersionString
    quick = [bool]$Quick
    flood_seconds = $FloodSeconds
    git_commit = $gitCommit
    overall = $overall
    total_duration_ms = $totalMs
    gates = $gates
}

$jsonPath = Join-Path $outRoot "chaos-qa-$stamp.json"
$mdPath = Join-Path $outRoot "chaos-qa-$stamp.md"
$report | ConvertTo-Json -Depth 8 | Set-Content -Path $jsonPath -Encoding utf8

$md = [System.Collections.Generic.List[string]]::new()
$md.Add('# HABIFF CAST — Broadcast Chaos QA Readiness Report')
$md.Add('')
$md.Add("- Generated: $($report.generated_at)")
$md.Add("- Host: $($report.host) ($($report.platform))")
$md.Add("- Mode: $(if ($Quick) { 'Quick (smoke)' } else { 'Full' }) · Flood: $FloodSeconds s")
$md.Add("- Git commit: $(if ($gitCommit) { $gitCommit } else { 'n/a' })")
$md.Add("- **Overall: $overall**")
$md.Add('')
$md.Add('| Gate | Status | Duration (ms) | Evidence |')
$md.Add('| --- | --- | ---: | --- |')
foreach ($g in $gates) {
    $ev = ("$($g.evidence)" -replace '\|', '\|' -replace "`r?`n", ' ')
    $md.Add("| $($g.name) | $($g.status) | $($g.duration_ms) | $ev |")
}
$md.Add('')
if ($overallReady) {
    $md.Add('Go-live approval: READY. All mandatory gates passed. The pro replay gate is SKIPPED only when the sibling habiff-cast-pro repository is absent.')
} else {
    $md.Add("Go-live approval: NOT READY. Failed gates: $((($failedGates | ForEach-Object { $_.name }) -join ', ')).")
}
$md | Set-Content -Path $mdPath -Encoding utf8

Write-Host ''
Write-Host "OVERALL: $overall" -ForegroundColor $(if ($overallReady) { 'Green' } else { 'Red' })
Write-Host "Report (JSON): $jsonPath"
Write-Host "Report (MD):   $mdPath"

if ($overallReady) { exit 0 } else { exit 1 }
