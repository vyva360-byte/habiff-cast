#requires -Version 7.0
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path (Split-Path -Parent $PSScriptRoot) 'lib/SidecarBundle.ps1')

$script:tests = 0
$failures = [Collections.Generic.List[string]]::new()
function Assert-True([bool]$Condition, [string]$Message) {
    $script:tests++
    if (-not $Condition) { $failures.Add($Message) }
}
function Assert-Throws([scriptblock]$Action, [string]$Pattern, [string]$Message) {
    $script:tests++
    try { & $Action; $failures.Add("$Message (did not throw)") }
    catch { if ($_.Exception.Message -notmatch $Pattern) { $failures.Add("$Message (wrong error: $($_.Exception.Message))") } }
}

$temp = Join-Path ([IO.Path]::GetTempPath()) ("habiff-sidecar-tests-" + [guid]::NewGuid().ToString('N'))
$archiveRoot = Join-Path $temp 'archive'
$cache = Join-Path $temp 'cache'
$stage = Join-Path $temp 'stage'
[IO.Directory]::CreateDirectory($archiveRoot) | Out-Null
[IO.Directory]::CreateDirectory($cache) | Out-Null
Add-Type -AssemblyName System.IO.Compression.FileSystem

try {
    $payloads = [ordered]@{
        'mediamtx.exe' = [Text.Encoding]::UTF8.GetBytes('fake mediamtx executable')
        'LICENSE' = [Text.Encoding]::UTF8.GetBytes('fake mediamtx license')
        'ffmpeg-test/bin/ffmpeg.exe' = [Text.Encoding]::UTF8.GetBytes('fake ffmpeg executable')
        'ffmpeg-test/bin/ffprobe.exe' = [Text.Encoding]::UTF8.GetBytes('fake ffprobe executable')
        'ffmpeg-test/bin/avutil-61.dll' = [Text.Encoding]::UTF8.GetBytes('fake avutil dll')
        'ffmpeg-test/LICENSE.txt' = [Text.Encoding]::UTF8.GetBytes('fake ffmpeg license')
    }
    $archives = @(
        @{ Name = 'mediamtx_test.zip'; Root = ''; Files = @('mediamtx.exe', 'LICENSE') },
        @{ Name = 'ffmpeg_test.zip'; Root = 'ffmpeg-test'; Files = @('ffmpeg-test/bin/ffmpeg.exe', 'ffmpeg-test/bin/ffprobe.exe', 'ffmpeg-test/bin/avutil-61.dll', 'ffmpeg-test/LICENSE.txt') }
    )
    $lock = [ordered]@{
        schema = 1
        target = 'x86_64-pc-windows-msvc'
    }
    foreach ($archive in $archives) {
        $zipPath = Join-Path $cache $archive.Name
        $zip = [IO.Compression.ZipFile]::Open($zipPath, [IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($name in $archive.Files) {
                $entry = $zip.CreateEntry($name)
                $stream = $entry.Open()
                $bytes = $payloads[$name]
                $stream.Write($bytes, 0, $bytes.Length)
                $stream.Dispose()
            }
        } finally { $zip.Dispose() }
        $archiveHash = Get-LowerSha256 -Path $zipPath
        $pkgName = if ($archive.Name -like 'mediamtx*') { 'mediamtx' } else { 'ffmpeg' }
        $files = [Collections.Generic.List[object]]::new()
        $notices = [Collections.Generic.List[object]]::new()
        foreach ($name in $archive.Files) {
            $relative = if ($archive.Root) { $name.Substring($archive.Root.Length + 1) } else { $name }
            $bytes = $payloads[$name]
            $sha = [Security.Cryptography.SHA256]::HashData($bytes)
            $hex = ([BitConverter]::ToString($sha)).Replace('-', '').ToLowerInvariant()
            if ($relative -eq 'LICENSE' -or $relative -eq 'LICENSE.txt') {
                $notices.Add([ordered]@{
                    source = $relative
                    destination = "licenses/$pkgName/LICENSE.txt"
                    sha256 = $hex
                })
            } else {
                $destination = "sidecars/$([IO.Path]::GetFileName($relative))"
                $item = [ordered]@{
                    source = $relative
                    destination = $destination
                    sha256 = $hex
                }
                if ($relative -like '*.exe') {
                    $item.external_bin = [IO.Path]::GetFileNameWithoutExtension($relative)
                }
                $files.Add($item)
            }
        }
        $lock[$pkgName] = [ordered]@{
            archive_url = "https://example.invalid/$($archive.Name)"
            archive_file = $archive.Name
            archive_sha256 = $archiveHash
            archive_root = $archive.Root
            files = $files
            notices = $notices
        }
        if ($pkgName -eq 'ffmpeg') { $lock[$pkgName]['variant'] = 'win64-lgpl-shared-test' }
    }
    $lockPath = Join-Path $temp 'lock.json'
    $lock | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $lockPath -Encoding utf8NoBOM
    $parsed = Get-SidecarLock -LockPath $lockPath
    Assert-SidecarLock -Lock $parsed

    $result = Invoke-SidecarBundleStaging -LockPath $lockPath -CacheDirectory $cache -StageDirectory $stage -Offline
    Assert-True ($result.ok -eq $true) 'offline staging should succeed'
    Assert-True ($result.files -eq 6) 'all six files should be represented in the manifest'
    Assert-True (Test-Path (Join-Path $stage 'binaries/mediamtx-x86_64-pc-windows-msvc.exe')) 'MediaMTX target-triple executable missing'
    Assert-True (Test-Path (Join-Path $stage 'binaries/ffmpeg-x86_64-pc-windows-msvc.exe')) 'FFmpeg target-triple executable missing'
    Assert-True (Test-Path (Join-Path $stage 'binaries/ffprobe-x86_64-pc-windows-msvc.exe')) 'FFprobe target-triple executable missing'
    Assert-True (Test-Path (Join-Path $stage 'sidecars/avutil-61.dll')) 'DLL resource missing'
    Assert-True (Test-Path (Join-Path $stage 'sidecars/sidecars.json')) 'runtime manifest missing'
    Assert-True (Test-Path (Join-Path $stage 'licenses/ffmpeg/LICENSE.txt')) 'FFmpeg license missing'

    $manifest = Get-Content (Join-Path $stage 'sidecars/sidecars.json') -Raw | ConvertFrom-Json
    Assert-True ($manifest.target -eq 'x86_64-pc-windows-msvc') 'manifest target mismatch'
    Assert-True (@($manifest.sidecars).Count -eq 6) 'manifest entry count mismatch'

    $expected = @{
        'mediamtx' = @{
            File = 'mediamtx.exe'; Location = 'executable'
            Staged = 'binaries/mediamtx-x86_64-pc-windows-msvc.exe'
        }
        'ffmpeg' = @{
            File = 'ffmpeg.exe'; Location = 'executable'
            Staged = 'binaries/ffmpeg-x86_64-pc-windows-msvc.exe'
        }
        'ffmpeg/avutil-61.dll' = @{
            File = 'sidecars/avutil-61.dll'; Location = 'resource'
            Staged = 'sidecars/avutil-61.dll'
        }
        'ffprobe' = @{
            File = 'ffprobe.exe'; Location = 'executable'
            Staged = 'binaries/ffprobe-x86_64-pc-windows-msvc.exe'
        }
        'mediamtx/LICENSE.txt' = @{
            File = 'licenses/mediamtx/LICENSE.txt'; Location = 'resource'
            Staged = 'licenses/mediamtx/LICENSE.txt'
        }
        'ffmpeg/LICENSE.txt' = @{
            File = 'licenses/ffmpeg/LICENSE.txt'; Location = 'resource'
            Staged = 'licenses/ffmpeg/LICENSE.txt'
        }
    }
    foreach ($name in $expected.Keys) {
        $hits = @($manifest.sidecars | Where-Object { $_.name -eq $name })
        Assert-True ($hits.Count -eq 1) "manifest must contain exactly one '$name'"
        if ($hits.Count -ne 1) { continue }
        $want = $expected[$name]
        Assert-True ($hits[0].file_name -eq $want.File) "$name file_name mismatch"
        Assert-True ($hits[0].location -eq $want.Location) "$name location mismatch"
        Assert-True (Test-Path -LiteralPath (Join-Path $stage $want.Staged) -PathType Leaf) "$name expected staged path missing"
    }

    $badCache = Join-Path $temp 'bad-cache'
    Copy-Item $cache $badCache -Recurse
    $badArchive = Join-Path $badCache 'mediamtx_test.zip'
    [IO.File]::AppendAllText($badArchive, 'tampered')
    Assert-Throws {
        Invoke-SidecarBundleStaging -LockPath $lockPath -CacheDirectory $badCache -StageDirectory (Join-Path $temp 'bad-stage') -Offline
    } 'archive SHA-256 mismatch' 'cached archive tampering must be rejected offline'

    $tamperedLock = Get-Content $lockPath -Raw | ConvertFrom-Json -Depth 20
    $tamperedLock.mediamtx.files[0].sha256 = '00' * 32
    $tamperedLockPath = Join-Path $temp 'tampered-lock.json'
    $tamperedLock | ConvertTo-Json -Depth 20 | Set-Content $tamperedLockPath -Encoding utf8NoBOM
    Assert-Throws {
        Invoke-SidecarBundleStaging -LockPath $tamperedLockPath -CacheDirectory $cache -StageDirectory (Join-Path $temp 'tampered-stage') -Offline
    } 'SHA-256 mismatch' 'extracted-file tampering must be rejected'

    $unsafeLock = Get-Content $lockPath -Raw | ConvertFrom-Json -Depth 20
    $unsafeLock.mediamtx.files[0].destination = '../escape.exe'
    $unsafeLockPath = Join-Path $temp 'unsafe-lock.json'
    $unsafeLock | ConvertTo-Json -Depth 20 | Set-Content $unsafeLockPath -Encoding utf8NoBOM
    $unsafeParsed = Get-SidecarLock -LockPath $unsafeLockPath
    Assert-Throws { Assert-SidecarLock -Lock $unsafeParsed } "without '\.\.'" 'parent-directory destinations must be rejected'
    Assert-Throws { Assert-SafeRelativePath -Path '' -Label 'empty root' } 'non-empty relative path' 'empty paths must be rejected by the generic guard'

    $missingManifestStage = Join-Path $temp 'missing-manifest'
    [IO.Directory]::CreateDirectory($missingManifestStage) | Out-Null
    Assert-Throws {
        Test-StagedSidecarBundle -Lock $parsed -StageDirectory $missingManifestStage -Target $parsed.target
    } 'manifest is missing' 'missing runtime manifest must be rejected'

    $badManifestStage = Join-Path $temp 'bad-manifest'
    Copy-Item $stage $badManifestStage -Recurse
    $badManifestPath = Join-Path $badManifestStage 'sidecars/sidecars.json'
    $badManifest = Get-Content $badManifestPath -Raw | ConvertFrom-Json -Depth 10
    ($badManifest.sidecars | Where-Object name -eq 'ffmpeg').file_name = 'sidecars/ffmpeg.exe'
    $badManifest | ConvertTo-Json -Depth 10 | Set-Content $badManifestPath -Encoding utf8NoBOM
    Assert-Throws {
        Test-StagedSidecarBundle -Lock $parsed -StageDirectory $badManifestStage -Target $parsed.target
    } 'file_name mismatch' 'wrong executable manifest file_name must be rejected'

    $badManifest = Get-Content $badManifestPath -Raw | ConvertFrom-Json -Depth 10
    ($badManifest.sidecars | Where-Object name -eq 'ffmpeg').file_name = 'ffmpeg.exe'
    ($badManifest.sidecars | Where-Object name -eq 'ffmpeg').location = 'resource'
    $badManifest | ConvertTo-Json -Depth 10 | Set-Content $badManifestPath -Encoding utf8NoBOM
    Assert-Throws {
        Test-StagedSidecarBundle -Lock $parsed -StageDirectory $badManifestStage -Target $parsed.target
    } 'location mismatch' 'wrong executable manifest location must be rejected'

    $badManifest = Get-Content (Join-Path $stage 'sidecars/sidecars.json') -Raw | ConvertFrom-Json -Depth 10
    ($badManifest.sidecars | Where-Object name -eq 'ffmpeg/avutil-61.dll').file_name = 'avutil-61.dll'
    $badManifest | ConvertTo-Json -Depth 10 | Set-Content $badManifestPath -Encoding utf8NoBOM
    Assert-Throws {
        Test-StagedSidecarBundle -Lock $parsed -StageDirectory $badManifestStage -Target $parsed.target
    } 'file_name mismatch' 'wrong DLL manifest file_name must be rejected'

    $badManifest = Get-Content (Join-Path $stage 'sidecars/sidecars.json') -Raw | ConvertFrom-Json -Depth 10
    $ffmpegEntry = @($badManifest.sidecars | Where-Object name -eq 'ffmpeg')[0]
    $ffmpegEntry.PSObject.Properties.Remove('location')
    $badManifest | ConvertTo-Json -Depth 10 | Set-Content $badManifestPath -Encoding utf8NoBOM
    Assert-Throws {
        Test-StagedSidecarBundle -Lock $parsed -StageDirectory $badManifestStage -Target $parsed.target
    } 'location mismatch' 'missing manifest location must be rejected'

    if ($failures.Count) {
        $failures | ForEach-Object { Write-Error $_ }
        exit 1
    }
    [pscustomobject]@{ ok = $true; tests = $script:tests; temp = $temp } | ConvertTo-Json
}
finally {
    if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
}