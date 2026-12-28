#!/usr/bin/env pwsh
#requires -Version 7.0
<#
.SYNOPSIS
    Native Windows acceptance gate for the public HABIFF CAST repository.
.DESCRIPTION
    Runs the automatable native Windows gates and writes a timestamped JSON +
    Markdown report under reports/native-windows/run-<UTC>/:

      ENV-01    Windows/toolchain gate (OS, arch, rustc/cargo MSVC, node, pnpm, git)
      OBS-01    OBS install/port probe + scripts/preflight.ps1 -Json (unless -SkipObs)
      BUILD-01  pnpm install --frozen-lockfile
      BUILD-02  node scripts/check-licenses.mjs
      BUILD-03  pnpm --filter habiff-cast-desktop build (+ dist/index.html check)
      TEST-01   cargo test --workspace --locked (native Windows)
      INST-01   tauri build -> MSI + NSIS, SHA-256, SHA256SUMS.txt,
                unsigned-release.json (unless -SkipInstallers)
      CHAOS-01  scripts/run-broadcast-chaos-qa.ps1 (full 30 min by default,
                unless -SkipChaos)

    The script does NOT prove real OBS scenes, audio output, Stream Deck HID,
    MIDI, Companion, VDO.Ninja or manual install/update/uninstall behavior.
    Run the manual items in docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md and
    docs/acceptance/MANUAL-DEVICE-ACCEPTANCE.md for those.

    Exit codes: 0 = NATIVE_WINDOWS_ACCEPTANCE_OK
                1 = NATIVE_WINDOWS_ACCEPTANCE_FAILED
                2 = not run on Windows
.PARAMETER SkipInstallers
    Skip the Tauri MSI/NSIS build and artifact collection.
.PARAMETER SkipChaos
    Skip the chaos harness.
.PARAMETER SkipObs
    Skip the OBS/preflight environment probe.
.PARAMETER ChaosSeconds
    Telemetry flood length in seconds for the chaos harness. Default 1800
    (the blueprint's 30-minute gate). Do not lower it for acceptance.
.PARAMETER OutputDir
    Report root, relative to the repository root unless absolute.
.PARAMETER ObsExe
    Path to OBS Studio obs64.exe used for the environment probe.
#>
param(
    [switch]$SkipInstallers,
    [switch]$SkipChaos,
    [switch]$SkipObs,
    [int]$ChaosSeconds = 1800,
    [string]$OutputDir = 'reports/native-windows',
    [string]$ObsExe = 'C:\Program Files\obs-studio\bin\64bit\obs64.exe'
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if (-not $IsWindows) {
    Write-Host 'native-windows-acceptance.ps1 must run on Windows (detected a non-Windows host).' -ForegroundColor Red
    exit 2
}

$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

$startedAt = [DateTime]::UtcNow
$stamp = $startedAt.ToString('yyyyMMdd-HHmmss')
$reportRoot = if ([IO.Path]::IsPathRooted($OutputDir)) { $OutputDir } else { Join-Path $repoRoot $OutputDir }
$runDir = Join-Path $reportRoot "run-$stamp"
$logDir = Join-Path $runDir 'logs'
$artifactDir = Join-Path $runDir 'artifacts'
New-Item -ItemType Directory -Force -Path $logDir | Out-Null

$steps = [System.Collections.Generic.List[object]]::new()
$artifacts = [System.Collections.Generic.List[object]]::new()

function Add-Result {
    param(
        [string]$Id,
        [string]$Name,
        [string]$Status,
        [double]$Seconds,
        [string]$Evidence
    )
    $steps.Add([ordered]@{
            id       = $Id
            name     = $Name
            status   = $Status
            seconds  = [Math]::Round($Seconds, 1)
            evidence = $Evidence
        })
    $color = switch ($Status) { 'PASS' { 'Green' } 'FAIL' { 'Red' } 'SKIP' { 'Yellow' } default { 'DarkGray' } }
    Write-Host ("[{0}] {1} {2} ({3} s) - {4}" -f $Status, $Id, $Name, [Math]::Round($Seconds, 1), $Evidence) -ForegroundColor $color
}

function Invoke-LoggedStep {
    param(
        [string]$LogName,
        [scriptblock]$Block
    )
    $logPath = Join-Path $logDir $LogName
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $global:LASTEXITCODE = 0
    $out = @()
    $code = 1
    try {
        $out = @(& $Block 2>&1 | ForEach-Object { "$_" })
        $code = $LASTEXITCODE
        if ($null -eq $code) { $code = 0 }
    } catch {
        $out += ("ERROR: " + $_.Exception.Message)
        $code = 1
    }
    $sw.Stop()
    $out | Set-Content -Path $logPath -Encoding utf8
    foreach ($line in ($out | Select-Object -Last 8)) { Write-Host "    $line" -ForegroundColor DarkGray }
    $tail = (($out | Select-Object -Last 3) -join ' | ')
    if ($tail.Length -gt 240) { $tail = $tail.Substring(0, 240) + '...' }
    return [pscustomobject]@{
        Code    = [int]$code
        Seconds = $sw.Elapsed.TotalSeconds
        Log     = $logPath
        Tail    = $tail
    }
}

function Get-TestTotals {
    param([string]$LogPath)
    $passed = 0
    $failed = 0
    $ignored = 0
    if (-not (Test-Path $LogPath)) {
        return [pscustomobject]@{ Passed = 0; Failed = 0; Ignored = 0 }
    }
    foreach ($line in (Get-Content -Path $LogPath)) {
        if ($line -match 'test result: (ok|FAILED)\.\s+(\d+) passed;\s+(\d+) failed;\s+(\d+) ignored') {
            $passed += [int]$Matches[2]
            $failed += [int]$Matches[3]
            $ignored += [int]$Matches[4]
        }
    }
    return [pscustomobject]@{ Passed = $passed; Failed = $failed; Ignored = $ignored }
}

function Get-FirstLine {
    param([string]$Text)
    if (-not $Text) { return '' }
    $line = ($Text -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1)
    if ($line) { return $line.Trim() }
    return ''
}

function Test-TcpPort {
    param([int]$Port)
    $client = [System.Net.Sockets.TcpClient]::new()
    try {
        $task = $client.ConnectAsync('127.0.0.1', $Port)
        if ($task.Wait(300)) { return $client.Connected }
        return $false
    } catch {
        return $false
    } finally {
        $client.Dispose()
    }
}

# ---------------------------------------------------------------------------
# Checkout identity
# ---------------------------------------------------------------------------
$gitCommit = ''
$gitTree = ''
$gitBranch = ''
$gitDirty = $false
try {
    $gitCommit = (& git rev-parse HEAD 2>$null | Select-Object -First 1).Trim()
    $gitTree = (& git rev-parse 'HEAD^{tree}' 2>$null | Select-Object -First 1).Trim()
    $gitBranch = (& git rev-parse --abbrev-ref HEAD 2>$null | Select-Object -First 1).Trim()
    $porcelain = @(& git status --porcelain 2>$null)
    $gitDirty = ($porcelain.Count -gt 0)
} catch {
    Write-Host "warning: could not read git identity: $($_.Exception.Message)" -ForegroundColor Yellow
}

$expectedPnpm = '10.28.0'
if (Test-Path 'package.json') {
    try {
        $pkg = Get-Content 'package.json' -Raw | ConvertFrom-Json
        if ($pkg.packageManager -match '^pnpm@(.+)$') { $expectedPnpm = $Matches[1] }
    } catch { }
}
$tauriVersion = '1.0.0'
if (Test-Path 'apps/desktop/src-tauri/tauri.conf.json') {
    try {
        $tauriConf = Get-Content 'apps/desktop/src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json
        if ($tauriConf.version) { $tauriVersion = [string]$tauriConf.version }
    } catch { }
}

# ---------------------------------------------------------------------------
# ENV-01: Windows and toolchain gate
# ---------------------------------------------------------------------------
$toolchain = [ordered]@{
    os_caption     = ''
    os_version     = ''
    os_build       = ''
    os_arch        = $env:PROCESSOR_ARCHITECTURE
    is_64bit_os    = [Environment]::Is64BitOperatingSystem
    powershell     = $PSVersionTable.PSVersion.ToString()
    rustc          = ''
    cargo          = ''
    rustup_targets = @()
    node           = ''
    pnpm           = ''
    git            = ''
}
try {
    $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop
    $toolchain.os_caption = [string]$os.Caption
    $toolchain.os_version = [string]$os.Version
    $toolchain.os_build = [string]$os.BuildNumber
} catch {
    $toolchain.os_caption = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
    $toolchain.os_version = [Environment]::OSVersion.VersionString
}

$envResult = Invoke-LoggedStep -LogName 'env-01.log' -Block {
    Write-Host "== environment =="
    Write-Host "OS: $($toolchain.os_caption) $($toolchain.os_version) build $($toolchain.os_build) arch $($toolchain.os_arch) 64bit=$($toolchain.is_64bit_os)"
    Write-Host "PowerShell: $($toolchain.powershell)"
    foreach ($tool in @('rustc', 'cargo', 'node', 'pnpm', 'git')) {
        $cmd = Get-Command $tool -ErrorAction SilentlyContinue
        if (-not $cmd) { throw "required tool not found on PATH: $tool" }
        $ver = & $tool --version 2>&1 | Out-String
        $first = Get-FirstLine $ver
        Write-Host "$tool : $first"
        switch ($tool) {
            'rustc' { $toolchain.rustc = $first }
            'cargo' { $toolchain.cargo = $first }
            'node' { $toolchain.node = $first }
            'pnpm' { $toolchain.pnpm = $first }
            'git' { $toolchain.git = $first }
        }
    }
    $targets = @(& rustup target list --installed 2>&1 | ForEach-Object { "$_".Trim() } | Where-Object { $_ -ne '' })
    $toolchain.rustup_targets = $targets
    Write-Host "rustup targets: $($targets -join ', ')"
    if (-not $toolchain.is_64bit_os) { throw 'Windows x64 is required (64-bit OS not detected)' }
    $rustcOut = & rustc -vV 2>&1 | Out-String
    if ($rustcOut -notmatch 'host: x86_64-pc-windows-msvc') { throw "rustc host is not x86_64-pc-windows-msvc: $((Get-FirstLine $rustcOut))" }
    if ($targets -notcontains 'x86_64-pc-windows-msvc') { throw 'rustup target x86_64-pc-windows-msvc is not installed' }
    $nodeFirst = Get-FirstLine (& node --version 2>&1 | Out-String)
    if ($nodeFirst -notmatch '^v(\d+)\.') { throw "cannot parse node version: $nodeFirst" }
    if ([int]$Matches[1] -lt 22) { throw "Node 22+ is required, found $nodeFirst" }
    $pnpmFirst = Get-FirstLine (& pnpm --version 2>&1 | Out-String)
    if ($pnpmFirst -ne $expectedPnpm) { throw "pnpm $expectedPnpm is required (package.json packageManager), found $pnpmFirst" }
    Write-Host 'ENV_01_OK'
}
if ($envResult.Code -eq 0) {
    Add-Result 'ENV-01' 'Windows x64 + toolchain gate' 'PASS' $envResult.Seconds "$($toolchain.node); pnpm $($toolchain.pnpm); $($toolchain.rustc); host x86_64-pc-windows-msvc"
} else {
    Add-Result 'ENV-01' 'Windows x64 + toolchain gate' 'FAIL' $envResult.Seconds $envResult.Tail
}

# ---------------------------------------------------------------------------
# OBS-01: rig / OBS probe + preflight JSON
# ---------------------------------------------------------------------------
$obsInfo = [ordered]@{
    obs_exe             = $ObsExe
    obs_exe_found       = $false
    obs_file_version    = $null
    obs_process_running = $false
    obs_ws_port         = 4455
    obs_ws_port_open    = $false
    preflight_json      = $null
}
if (-not $SkipObs) {
    $obsResult = Invoke-LoggedStep -LogName 'obs-01.log' -Block {
        $obsInfo.obs_process_running = @(Get-Process -Name 'obs64' -ErrorAction SilentlyContinue).Count -gt 0
        if (Test-Path -LiteralPath $ObsExe) {
            $obsInfo.obs_exe_found = $true
            $obsInfo.obs_file_version = (Get-Item -LiteralPath $ObsExe).VersionInfo.ProductVersion
        }
        $obsInfo.obs_ws_port_open = Test-TcpPort 4455
        Write-Host "OBS exe: $ObsExe found=$($obsInfo.obs_exe_found) version=$($obsInfo.obs_file_version)"
        Write-Host "OBS process running: $($obsInfo.obs_process_running); TCP 4455 open: $($obsInfo.obs_ws_port_open)"
        $preJson = (& pwsh -NoProfile -File scripts/preflight.ps1 -Json 2>&1 | Out-String)
        $preCode = $LASTEXITCODE
        $prePath = Join-Path $runDir 'preflight.json'
        Set-Content -Path $prePath -Value $preJson -Encoding utf8
        $obsInfo.preflight_json = $prePath
        Write-Host $preJson
        if ($preCode -ne 0) { throw "scripts/preflight.ps1 reported missing required tools (exit $preCode)" }
        Write-Host 'OBS_01_OK'
    }
    $obsEvidence = "obs_exe_found=$($obsInfo.obs_exe_found) version=$($obsInfo.obs_file_version); obs64_running=$($obsInfo.obs_process_running); tcp_4455_open=$($obsInfo.obs_ws_port_open); preflight=$(if ($obsInfo.preflight_json) { 'saved' } else { 'none' })"
    if ($obsResult.Code -eq 0) {
        Add-Result 'OBS-01' 'OBS install/port probe + preflight' 'PASS' $obsResult.Seconds $obsEvidence
    } else {
        Add-Result 'OBS-01' 'OBS install/port probe + preflight' 'FAIL' $obsResult.Seconds "$obsEvidence | $($obsResult.Tail)"
    }
} else {
    Add-Result 'OBS-01' 'OBS install/port probe + preflight' 'SKIP' 0 '-SkipObs'
}

# ---------------------------------------------------------------------------
# BUILD-01..03, TEST-01 (chained: a failure marks dependents NOT_RUN)
# ---------------------------------------------------------------------------
$canContinue = $true

if ($canContinue) {
    $r = Invoke-LoggedStep -LogName 'build-01-pnpm-install.log' -Block {
        & pnpm install --frozen-lockfile
        if ($LASTEXITCODE -ne 0) { throw "pnpm install --frozen-lockfile failed (exit $LASTEXITCODE)" }
        Write-Host 'BUILD_01_OK'
    }
    if ($r.Code -eq 0) {
        Add-Result 'BUILD-01' 'pnpm install --frozen-lockfile' 'PASS' $r.Seconds 'lockfile honored'
    } else {
        Add-Result 'BUILD-01' 'pnpm install --frozen-lockfile' 'FAIL' $r.Seconds $r.Tail
        $canContinue = $false
    }
} else {
    Add-Result 'BUILD-01' 'pnpm install --frozen-lockfile' 'NOT_RUN' 0 'previous step failed'
}

if ($canContinue) {
    $r = Invoke-LoggedStep -LogName 'build-02-license-check.log' -Block {
        & node scripts/check-licenses.mjs
        if ($LASTEXITCODE -ne 0) { throw "check-licenses failed (exit $LASTEXITCODE)" }
        Write-Host 'BUILD_02_OK'
    }
    if ($r.Code -eq 0) {
        Add-Result 'BUILD-02' 'License/contamination scan' 'PASS' $r.Seconds 'scripts/check-licenses.mjs'
    } else {
        Add-Result 'BUILD-02' 'License/contamination scan' 'FAIL' $r.Seconds $r.Tail
        $canContinue = $false
    }
} else {
    Add-Result 'BUILD-02' 'License/contamination scan' 'NOT_RUN' 0 'previous step failed'
}

if ($canContinue) {
    $r = Invoke-LoggedStep -LogName 'build-03-desktop-build.log' -Block {
        & pnpm --filter habiff-cast-desktop build
        if ($LASTEXITCODE -ne 0) { throw "desktop build failed (exit $LASTEXITCODE)" }
        if (-not (Test-Path 'apps/desktop/dist/index.html')) { throw 'apps/desktop/dist/index.html was not produced by the Vite build' }
        Write-Host 'BUILD_03_OK'
    }
    if ($r.Code -eq 0) {
        Add-Result 'BUILD-03' 'Desktop typecheck + Vite production build' 'PASS' $r.Seconds 'apps/desktop/dist/index.html present'
    } else {
        Add-Result 'BUILD-03' 'Desktop typecheck + Vite production build' 'FAIL' $r.Seconds $r.Tail
        $canContinue = $false
    }
} else {
    Add-Result 'BUILD-03' 'Desktop typecheck + Vite production build' 'NOT_RUN' 0 'previous step failed'
}

$testTotals = [pscustomobject]@{ Passed = 0; Failed = 0; Ignored = 0 }
if ($canContinue) {
    $r = Invoke-LoggedStep -LogName 'test-01-cargo-test-workspace.log' -Block {
        & cargo test --workspace --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo test --workspace --locked failed (exit $LASTEXITCODE)" }
        Write-Host 'TEST_01_OK'
    }
    $testTotals = Get-TestTotals -LogPath $r.Log
    $testEvidence = "passed=$($testTotals.Passed) failed=$($testTotals.Failed) ignored=$($testTotals.Ignored)"
    if ($r.Code -eq 0) {
        if ($testTotals.Failed -ne 0 -or $testTotals.Passed -lt 1) {
            Add-Result 'TEST-01' 'cargo test --workspace --locked (native)' 'FAIL' $r.Seconds "$testEvidence (unexpected test totals)"
            $canContinue = $false
        } else {
            Add-Result 'TEST-01' 'cargo test --workspace --locked (native)' 'PASS' $r.Seconds $testEvidence
        }
    } else {
        Add-Result 'TEST-01' 'cargo test --workspace --locked (native)' 'FAIL' $r.Seconds "$testEvidence | $($r.Tail)"
        $canContinue = $false
    }
} else {
    Add-Result 'TEST-01' 'cargo test --workspace --locked (native)' 'NOT_RUN' 0 'previous step failed'
}

# ---------------------------------------------------------------------------
# INST-01: unsigned MSI + NSIS build and artifacts
# ---------------------------------------------------------------------------
$installerSummary = [ordered]@{ built = $false; msi = $null; nsis = $null; signed = $false }
if (-not $SkipInstallers) {
    if (-not $canContinue) {
        Add-Result 'INST-01' 'Unsigned MSI + NSIS build and artifacts' 'NOT_RUN' 0 'previous step failed'
    } else {
        $r = Invoke-LoggedStep -LogName 'inst-01-tauri-build.log' -Block {
            & pnpm --filter habiff-cast-desktop exec tauri build
            if ($LASTEXITCODE -ne 0) { throw "tauri build failed (exit $LASTEXITCODE)" }

            $bundleRoot = Join-Path $repoRoot 'target/release/bundle'
            $msiFiles = @(Get-ChildItem -Path (Join-Path $bundleRoot 'msi') -Filter '*.msi' -ErrorAction SilentlyContinue)
            $nsisFiles = @(Get-ChildItem -Path (Join-Path $bundleRoot 'nsis') -Filter '*.exe' -ErrorAction SilentlyContinue)
            if ($msiFiles.Count -ne 1) { throw "expected exactly 1 MSI under $bundleRoot\msi, found $($msiFiles.Count)" }
            if ($nsisFiles.Count -ne 1) { throw "expected exactly 1 NSIS installer under $bundleRoot\nsis, found $($nsisFiles.Count)" }

            New-Item -ItemType Directory -Force -Path $artifactDir | Out-Null
            $records = @()
            $sumLines = @()
            $anySigned = $false
            foreach ($file in @($msiFiles[0], $nsisFiles[0])) {
                $dest = Join-Path $artifactDir $file.Name
                Copy-Item -LiteralPath $file.FullName -Destination $dest -Force
                $hash = (Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash.ToLower()
                $sigStatus = 'Unknown'
                try {
                    $sig = Get-AuthenticodeSignature -FilePath $dest
                    $sigStatus = [string]$sig.Status
                } catch { }
                if ($sigStatus -eq 'Valid') { $anySigned = $true }
                $record = [ordered]@{
                    name                = $file.Name
                    path                = $dest
                    bytes               = [long]$file.Length
                    sha256              = $hash
                    authenticode_status = $sigStatus
                    kind                = if ($file.Extension -eq '.msi') { 'msi' } else { 'nsis' }
                }
                $records += $record
                $sumLines += "$hash  $($file.Name)"
                Write-Host ("artifact: {0} bytes={1} sha256={2} authenticode={3}" -f $file.Name, $file.Length, $hash, $sigStatus)
            }
            if ($anySigned) {
                throw 'a bundled installer returned Authenticode status Valid; this candidate is unsigned-only and must be reviewed before release'
            }

            $checksumsPath = Join-Path $artifactDir 'SHA256SUMS.txt'
            Set-Content -Path $checksumsPath -Value $sumLines -Encoding utf8
            $unsignedPath = Join-Path $artifactDir 'unsigned-release.json'
            [ordered]@{
                signed           = $false
                signature_type   = 'none'
                version          = $tauriVersion
                installer_count  = $records.Count
                generated_at_utc = [DateTime]::UtcNow.ToString('o')
                commit           = $gitCommit
                tree             = $gitTree
                files            = @($records | ForEach-Object { $_.name })
                checksums        = @($records | ForEach-Object { [ordered]@{ name = $_.name; sha256 = $_.sha256; bytes = $_.bytes; authenticode_status = $_.authenticode_status } })
            } | ConvertTo-Json -Depth 6 | Set-Content -Path $unsignedPath -Encoding utf8

            # Hand details back to the caller through a side file (scriptblock scope).
            [ordered]@{ records = $records; checksums = $checksumsPath; unsigned = $unsignedPath } |
                ConvertTo-Json -Depth 6 | Set-Content -Path (Join-Path $runDir 'installer-build-result.json') -Encoding utf8
            Write-Host 'INST_01_OK'
        }

        if ($r.Code -eq 0 -and (Test-Path (Join-Path $runDir 'installer-build-result.json'))) {
            $builtResult = Get-Content (Join-Path $runDir 'installer-build-result.json') -Raw | ConvertFrom-Json
            foreach ($rec in $builtResult.records) {
                $artifacts.Add([ordered]@{
                        name                = $rec.name
                        kind                = $rec.kind
                        bytes               = [long]$rec.bytes
                        sha256              = $rec.sha256
                        authenticode_status = $rec.authenticode_status
                        copied_to           = $rec.path
                    })
                if ($rec.kind -eq 'msi') { $installerSummary.msi = $rec }
                if ($rec.kind -eq 'nsis') { $installerSummary.nsis = $rec }
            }
            $installerSummary.built = $true
            $evidence = (($artifacts | ForEach-Object { "$($_.name) $($_.sha256.Substring(0, 12))... $($_.bytes) bytes $($_.authenticode_status)" }) -join '; ')
            Add-Result 'INST-01' 'Unsigned MSI + NSIS build and artifacts' 'PASS' $r.Seconds $evidence
        } else {
            $tail = if (Test-Path (Join-Path $runDir 'installer-build-result.json')) { $r.Tail } else { "$($r.Tail)" }
            Add-Result 'INST-01' 'Unsigned MSI + NSIS build and artifacts' 'FAIL' $r.Seconds $tail
        }
    }
} else {
    Add-Result 'INST-01' 'Unsigned MSI + NSIS build and artifacts' 'SKIP' 0 '-SkipInstallers (artifacts and hashes missing)'
}

# ---------------------------------------------------------------------------
# CHAOS-01: chaos / soak harness
# ---------------------------------------------------------------------------
$chaosSummary = [ordered]@{ ran = $false; seconds = $ChaosSeconds; json = $null; md = $null; overall = $null; gates = @() }
if (-not $SkipChaos) {
    if ($ChaosSeconds -lt 1) { $ChaosSeconds = 1800 }
    $chaosOut = Join-Path $runDir 'chaos-qa'
    $r = Invoke-LoggedStep -LogName 'chaos-01.log' -Block {
        & pwsh -NoProfile -File scripts/run-broadcast-chaos-qa.ps1 -FloodSeconds $ChaosSeconds -OutputDir $chaosOut
        if ($LASTEXITCODE -ne 0) { throw "run-broadcast-chaos-qa.ps1 failed (exit $LASTEXITCODE)" }
        Write-Host 'CHAOS_01_OK'
    }
    $json = Get-ChildItem -Path $chaosOut -Filter 'chaos-qa-*.json' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    $md = Get-ChildItem -Path $chaosOut -Filter 'chaos-qa-*.md' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    $overall = $null
    $gateList = @()
    if ($json) {
        try {
            $reportJson = Get-Content $json.FullName -Raw | ConvertFrom-Json
            $overall = [string]$reportJson.overall
            $gateList = @($reportJson.gates | ForEach-Object { "$($_.name)=$($_.status)" })
            $chaosSummary.json = $json.FullName
            $chaosSummary.overall = $overall
            $chaosSummary.gates = $gateList
        } catch { }
    }
    if ($md) { $chaosSummary.md = $md.FullName }
    $chaosSummary.ran = $true
    $fullWindow = ($ChaosSeconds -ge 1800)
    if ($r.Code -eq 0 -and $overall -eq 'READY' -and $fullWindow) {
        Add-Result 'CHAOS-01' 'Chaos/soak harness (full 30 min)' 'PASS' $r.Seconds "flood=${ChaosSeconds}s overall=READY; $($gateList -join ', ')"
    } elseif ($r.Code -eq 0 -and $overall -eq 'READY' -and -not $fullWindow) {
        Add-Result 'CHAOS-01' 'Chaos/soak harness (full 30 min)' 'FAIL' $r.Seconds "overall=READY but flood=${ChaosSeconds}s is shorter than the 30-minute acceptance window"
    } else {
        Add-Result 'CHAOS-01' 'Chaos/soak harness (full 30 min)' 'FAIL' $r.Seconds "overall=$overall; $($r.Tail)"
    }
} else {
    Add-Result 'CHAOS-01' 'Chaos/soak harness (full 30 min)' 'SKIP' 0 '-SkipChaos (30-minute soak not run)'
}

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------
$failedSteps = @($steps | Where-Object { $_.status -eq 'FAIL' -or $_.status -eq 'NOT_RUN' })
$skippedSteps = @($steps | Where-Object { $_.status -eq 'SKIP' })
$partial = ($skippedSteps.Count -gt 0)
$passed = ($failedSteps.Count -eq 0)
$overallText = if ($passed -and -not $partial) { 'PASS' } elseif ($passed) { 'PASS_PARTIAL' } else { 'FAIL' }
$finishedAt = [DateTime]::UtcNow

$report = [ordered]@{
    generated_at_utc = $startedAt.ToString('o')
    finished_at_utc  = $finishedAt.ToString('o')
    host             = [Environment]::MachineName
    user             = [Environment]::UserName
    repo             = 'vyva360-byte/habiff-cast'
    branch           = $gitBranch
    commit           = $gitCommit
    tree             = $gitTree
    worktree_dirty   = $gitDirty
    overall          = $overallText
    partial          = $partial
    tests            = [ordered]@{ passed = $testTotals.Passed; failed = $testTotals.Failed; ignored = $testTotals.Ignored }
    toolchain        = $toolchain
    obs              = $obsInfo
    steps            = $steps
    artifacts        = $artifacts
    installers       = $installerSummary
    chaos            = $chaosSummary
    manual_required  = @(
        'docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md section 3 (real OBS OBS-01..OBS-16)',
        'docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md section 4 (INST-01..INST-15 install/update/uninstall)',
        'docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md section 5 (30-minute live app + OBS soak)',
        'docs/acceptance/MANUAL-DEVICE-ACCEPTANCE.md (Stream Deck, MIDI, audio, Companion, VDO.Ninja, touch)'
    )
}

$jsonPath = Join-Path $runDir "native-windows-acceptance-$stamp.json"
$mdPath = Join-Path $runDir "native-windows-acceptance-$stamp.md"
$report | ConvertTo-Json -Depth 10 | Set-Content -Path $jsonPath -Encoding utf8

$md = [System.Collections.Generic.List[string]]::new()
$md.Add('# HABIFF CAST — Native Windows Acceptance Report')
$md.Add('')
$md.Add("- Generated (UTC): $($report.generated_at_utc)")
$md.Add("- Host: $($report.host) / $($report.user)")
$md.Add("- OS: $($toolchain.os_caption) $($toolchain.os_version) build $($toolchain.os_build) arch $($toolchain.os_arch)")
$md.Add("- Branch / commit / tree: ``$gitBranch`` / ``$gitCommit`` / ``$gitTree``")
$md.Add("- Worktree dirty: $gitDirty")
$md.Add("- Toolchain: node $($toolchain.node); pnpm $($toolchain.pnpm); $($toolchain.rustc); $($toolchain.cargo)")
$md.Add("- Tests: passed=$($testTotals.Passed) failed=$($testTotals.Failed) ignored=$($testTotals.Ignored)")
$md.Add("- Overall: **$overallText** (partial=$partial)")
$md.Add('')
$md.Add('## Steps')
$md.Add('')
$md.Add('| ID | Step | Status | Seconds | Evidence |')
$md.Add('| --- | --- | --- | ---: | --- |')
foreach ($s in $steps) {
    $ev = ("" + $s.evidence) -replace '\|', '\|' -replace "`r?`n", ' '
    $md.Add("| $($s.id) | $($s.name) | $($s.status) | $($s.seconds) | $ev |")
}
$md.Add('')
$md.Add('## Installer artifacts')
$md.Add('')
if ($artifacts.Count -gt 0) {
    $md.Add('| File | Kind | Bytes | SHA-256 | Authenticode |')
    $md.Add('| --- | --- | ---: | --- | --- |')
    foreach ($a in $artifacts) {
        $md.Add("| $($a.name) | $($a.kind) | $($a.bytes) | $($a.sha256) | $($a.authenticode_status) |")
    }
    $md.Add('')
    $md.Add('- Artifacts folder: `artifacts/` (SHA256SUMS.txt and unsigned-release.json included).')
    $md.Add('- Signing: **none**. `unsigned-release.json` states signed=false, signature_type=none.')
} else {
    $md.Add('- No artifacts collected in this run (skipped or failed).')
}
$md.Add('')
$md.Add('## OBS probe')
$md.Add('')
$md.Add("- OBS exe found: $($obsInfo.obs_exe_found) ($ObsExe), version: $($obsInfo.obs_file_version)")
$md.Add("- OBS process running: $($obsInfo.obs_process_running); TCP 4455 open: $($obsInfo.obs_ws_port_open)")
$md.Add("- Preflight JSON: $($obsInfo.preflight_json)")
$md.Add('')
$md.Add('## Chaos / soak')
$md.Add('')
$md.Add("- Ran: $($chaosSummary.ran); flood seconds: $($chaosSummary.seconds); overall: $($chaosSummary.overall)")
$md.Add("- Gates: $($chaosSummary.gates -join ', ')")
$md.Add("- Reports: $($chaosSummary.json) ; $($chaosSummary.md)")
$md.Add('')
$md.Add('## Still required (manual, not provable by this script)')
$md.Add('')
foreach ($m in $report.manual_required) { $md.Add("- $m") }
$md.Add('')
$md.Add('Known gaps to record, not hide: in-memory DB (no restart persistence), no sidecars bundled in installers, TAKE audio cue recorded but not audible, PANIC previous-scene state not persisted across restart, touch `whoosh` pad id mismatch, LAN touch not reachable from the Tauri shell, unsigned artifacts only.')
$md | Set-Content -Path $mdPath -Encoding utf8

Write-Host ''
Write-Host "Report (JSON): $jsonPath"
Write-Host "Report (MD):   $mdPath"
Write-Host ''
if ($passed -and -not $partial) {
    Write-Host 'NATIVE_WINDOWS_ACCEPTANCE_OK' -ForegroundColor Green
    exit 0
}
if ($passed) {
    Write-Host 'NATIVE_WINDOWS_ACCEPTANCE_OK (partial: skipped steps listed in the report)' -ForegroundColor Yellow
    exit 0
}
Write-Host 'NATIVE_WINDOWS_ACCEPTANCE_FAILED' -ForegroundColor Red
exit 1
