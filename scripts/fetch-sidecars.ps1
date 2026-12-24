#requires -Version 7.0
[CmdletBinding()]
param(
    [string]$LockPath = (Join-Path (Split-Path -Parent $PSScriptRoot) 'sidecars/lock.json'),
    [string]$CacheDirectory = (Join-Path $env:TEMP 'habiff-cast-sidecars'),
    [string]$StageDirectory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'apps/desktop/src-tauri'),
    [switch]$Offline,
    [switch]$ForceDownload,
    [switch]$Clean,
    [switch]$Json
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib/SidecarBundle.ps1')

try {
    $result = Invoke-SidecarBundleStaging `
        -LockPath $LockPath `
        -CacheDirectory $CacheDirectory `
        -StageDirectory $StageDirectory `
        -Offline:$Offline `
        -ForceDownload:$ForceDownload `
        -Clean:$Clean
    if ($Json) {
        $result | ConvertTo-Json -Depth 5
    } else {
        Write-Host "Verified $($result.files) sidecar files. Runtime manifest: $($result.manifest)"
    }
}
catch {
    Write-Error "Sidecar staging failed: $($_.Exception.Message)"
    exit 1
}