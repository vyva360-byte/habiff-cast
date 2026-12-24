#requires -Version 7.0
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-SidecarLock {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$LockPath)

    if (-not (Test-Path -LiteralPath $LockPath -PathType Leaf)) {
        throw "Sidecar lock not found: $LockPath"
    }
    try {
        return Get-Content -LiteralPath $LockPath -Raw | ConvertFrom-Json -Depth 30
    }
    catch {
        throw "Invalid sidecar lock JSON at ${LockPath}: $($_.Exception.Message)"
    }
}

function Get-LowerSha256 {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Path)

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "File not found for SHA-256: $Path"
    }
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Assert-SidecarSha256 {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Value,
        [Parameter(Mandatory)][string]$Label
    )
    if ($Value -notmatch '^[0-9a-fA-F]{64}$') {
        throw "$Label must be a 64-character SHA-256 hex digest"
    }
}

function Assert-SafeRelativePath {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][AllowEmptyString()][string]$Path,
        [Parameter(Mandatory)][string]$Label
    )
    if ([string]::IsNullOrWhiteSpace($Path) -or $Path.Contains("`0")) {
        throw "$Label must be a non-empty relative path"
    }
    $normalized = $Path -replace '\\', '/'
    if ([IO.Path]::IsPathRooted($Path) -or
        $normalized -match '^[A-Za-z]:' -or
        $normalized.StartsWith('//') -or
        $normalized -match '(^|/)\.\.(/|$)') {
        throw "$Label must be a relative path without '..', drive prefixes, or UNC roots: $Path"
    }
    return $normalized
}

function Assert-HttpsUrl {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$Label
    )
    $uri = $null
    if (-not [Uri]::TryCreate($Url, [UriKind]::Absolute, [ref]$uri) -or
        $uri.Scheme -ne [Uri]::UriSchemeHttps -or
        -not [string]::IsNullOrEmpty($uri.UserInfo)) {
        throw "$Label must be an absolute HTTPS URL without userinfo"
    }
}

function Assert-SidecarLock {
    [CmdletBinding()]
    param([Parameter(Mandatory)]$Lock)

    if ($Lock.schema -ne 1) { throw "Unsupported sidecar lock schema: $($Lock.schema)" }
    if ($Lock.target -ne 'x86_64-pc-windows-msvc') {
        throw "Unsupported sidecar target: $($Lock.target)"
    }
    foreach ($name in @('mediamtx', 'ffmpeg')) {
        if (-not $Lock.PSObject.Properties[$name]) { throw "Sidecar lock is missing '$name'" }
        $package = $Lock.$name
        Assert-HttpsUrl -Url $package.archive_url -Label "$name.archive_url"
        Assert-SidecarSha256 -Value $package.archive_sha256 -Label "$name.archive_sha256"
        $archiveFile = Assert-SafeRelativePath -Path $package.archive_file -Label "$name.archive_file"
        if ($archiveFile.Contains('/')) { throw "$name.archive_file must be a leaf file name" }
        if ($package.PSObject.Properties['archive_root'] -and
            -not [string]::IsNullOrWhiteSpace([string]$package.archive_root)) {
            $null = Assert-SafeRelativePath -Path $package.archive_root -Label "$name.archive_root"
        }
        if ($package.PSObject.Properties['checksums_url'] -and
            -not [string]::IsNullOrWhiteSpace([string]$package.checksums_url)) {
            Assert-HttpsUrl -Url $package.checksums_url -Label "$name.checksums_url"
        }
        if ($package.PSObject.Properties['checksums_sha256'] -and
            -not [string]::IsNullOrWhiteSpace([string]$package.checksums_sha256)) {
            Assert-SidecarSha256 -Value $package.checksums_sha256 -Label "$name.checksums_sha256"
        }
        if ($name -eq 'ffmpeg' -and $package.variant -notmatch 'lgpl-shared') {
            throw 'FFmpeg must use the pinned LGPL shared Windows build so its DLLs can be bundled explicitly'
        }

        $destinations = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($entry in @($package.files) + @($package.notices)) {
            $source = Assert-SafeRelativePath -Path $entry.source -Label "$name entry source"
            $destination = Assert-SafeRelativePath -Path $entry.destination -Label "$name entry destination"
            if (-not $destinations.Add($destination)) {
                throw "Duplicate sidecar destination in lock: $destination"
            }
            Assert-SidecarSha256 -Value $entry.sha256 -Label "$destination sha256"
            if ($entry.PSObject.Properties['external_bin']) {
                if ($entry.external_bin -notmatch '^[a-z0-9][a-z0-9-]*$') {
                    throw "Invalid external_bin name '$($entry.external_bin)' for $source"
                }
                if (-not $destination.EndsWith('.exe', [StringComparison]::OrdinalIgnoreCase)) {
                    throw "External sidecar destination must be an .exe: $destination"
                }
            }
        }
    }
}

function Save-HttpsFile {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$Destination,
        [int]$MaxBytes = 1GB
    )
    Assert-HttpsUrl -Url $Url -Label 'download URL'
    $part = "$Destination.part"
    if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
    $lastError = $null
    foreach ($attempt in 1..3) {
        try {
            $response = Invoke-WebRequest -Uri $Url -OutFile $part -MaximumRedirection 5 -TimeoutSec 180 -UseBasicParsing -PassThru
            $finalUri = $response.BaseResponse.RequestMessage.RequestUri
            if ($null -eq $finalUri -or $finalUri.Scheme -ne 'https') {
                throw "Download redirected to a non-HTTPS URL: $finalUri"
            }
            $length = (Get-Item -LiteralPath $part).Length
            if ($length -le 0 -or $length -gt $MaxBytes) {
                throw "Downloaded file size $length is outside the allowed range (max $MaxBytes)"
            }
            Move-Item -LiteralPath $part -Destination $Destination -Force
            return
        }
        catch {
            $lastError = $_
            if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
            if ($attempt -lt 3) { Start-Sleep -Seconds ([Math]::Pow(2, $attempt)) }
        }
    }
    throw "Download failed for ${Url}: $($lastError.Exception.Message)"
}

function Get-UpstreamArchiveSha256 {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Package,
        [Parameter(Mandatory)][string]$CacheDirectory,
        [Parameter(Mandatory)][string]$Name
    )
    if (-not $Package.PSObject.Properties['checksums_url'] -or
        [string]::IsNullOrWhiteSpace([string]$Package.checksums_url)) {
        return $null
    }
    $checksumFile = Join-Path $CacheDirectory "$Name.checksums.sha256"
    Save-HttpsFile -Url $Package.checksums_url -Destination $checksumFile -MaxBytes 4MB
    if ($Package.PSObject.Properties['checksums_sha256'] -and
        -not [string]::IsNullOrWhiteSpace([string]$Package.checksums_sha256)) {
        $actual = Get-LowerSha256 -Path $checksumFile
        if ($actual -ne $Package.checksums_sha256.ToLowerInvariant()) {
            throw "$Name upstream checksums file SHA-256 mismatch (expected $($Package.checksums_sha256), got $actual)"
        }
    }
    foreach ($line in Get-Content -LiteralPath $checksumFile) {
        if ($line -match '^\s*([0-9a-fA-F]{64})\s+[* ]?(.+?)\s*$') {
            $entryName = ($Matches[2] -replace '\\', '/') -replace '^\./', ''
            if ($entryName -eq $Package.archive_file) {
                return $Matches[1].ToLowerInvariant()
            }
        }
    }
    throw "$Name upstream checksums file does not list $($Package.archive_file)"
}

function Expand-SelectedSidecarArchive {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ArchivePath,
        [Parameter(Mandatory)]$Package,
        [Parameter(Mandatory)][string]$DestinationRoot,
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Target
    )
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $root = [IO.Path]::GetFullPath($DestinationRoot)
    [IO.Directory]::CreateDirectory($root) | Out-Null
    $rootPrefix = $root.TrimEnd([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar) + [IO.Path]::DirectorySeparatorChar
    $expectedRoot = if ($Package.PSObject.Properties['archive_root'] -and
        -not [string]::IsNullOrWhiteSpace([string]$Package.archive_root)) {
        (Assert-SafeRelativePath -Path $Package.archive_root -Label "$Name.archive_root").TrimEnd('/')
    } else { '' }
    $wanted = @{}
    foreach ($entry in @($Package.files) + @($Package.notices)) {
        $source = Assert-SafeRelativePath -Path $entry.source -Label "$Name entry source"
        $entryName = if ($expectedRoot) { "$expectedRoot/$source" } else { $source }
        $wanted[$entryName] = $entry
    }

    $zip = [IO.Compression.ZipFile]::OpenRead($ArchivePath)
    try {
        if ($zip.Entries.Count -gt 4096) { throw "$Name archive has too many entries" }
        foreach ($entryName in $wanted.Keys) {
            $matches = @($zip.Entries | Where-Object {
                (($_.FullName -replace '\\', '/') -replace '^\./', '') -eq $entryName
            })
            if ($matches.Count -ne 1) {
                throw "$Name archive must contain exactly one '$entryName' (found $($matches.Count))"
            }
            $entry = $matches[0]
            $unixType = ($entry.ExternalAttributes -shr 16) -band 0xF000
            if ($unixType -eq 0xA000) { throw "$Name archive entry '$entryName' is a symlink" }
            if ($entry.Length -gt 1GB) { throw "$Name archive entry '$entryName' is too large" }

            $lockEntry = $wanted[$entryName]
            $relativePath = if ($lockEntry.PSObject.Properties['external_bin']) {
                "binaries/$($lockEntry.external_bin)-$Target.exe"
            } else {
                $lockEntry.destination
            }
            $null = Assert-SafeRelativePath -Path $relativePath -Label "$Name destination"
            $destination = [IO.Path]::GetFullPath((Join-Path $root ($relativePath -replace '/', [IO.Path]::DirectorySeparatorChar)))
            if (-not $destination.StartsWith($rootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                throw "$Name destination escapes the staging directory: $relativePath"
            }
            [IO.Directory]::CreateDirectory((Split-Path -Parent $destination)) | Out-Null
            $input = $entry.Open()
            $output = [IO.File]::Open($destination, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::None)
            try { $input.CopyTo($output) } finally { $output.Dispose(); $input.Dispose() }
            $expected = $lockEntry.sha256.ToLowerInvariant()
            $actual = Get-LowerSha256 -Path $destination
            if ($actual -ne $expected) {
                throw "$Name entry '$entryName' SHA-256 mismatch (expected $expected, got $actual)"
            }
        }
    }
    finally {
        $zip.Dispose()
    }
}

function Get-StagedPath {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$StageDirectory,
        [Parameter(Mandatory)]$Entry,
        [Parameter(Mandatory)][string]$Target
    )
    if ($Entry.PSObject.Properties['external_bin']) {
        return Join-Path $StageDirectory "binaries/$($Entry.external_bin)-$Target.exe"
    }
    return Join-Path $StageDirectory ($Entry.destination -replace '/', [IO.Path]::DirectorySeparatorChar)
}

function Get-SidecarManifestName {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$PackageName,
        [Parameter(Mandatory)]$Entry
    )
    if ($Entry.PSObject.Properties['external_bin']) {
        return [string]$Entry.external_bin
    }
    return "$PackageName/$([IO.Path]::GetFileName(([string]$Entry.destination -replace '\\', '/')))"
}

function Get-SidecarFileLocation {
    [CmdletBinding()]
    param([Parameter(Mandatory)]$Entry)
    if ($Entry.PSObject.Properties['external_bin']) {
        return 'executable'
    }
    return 'resource'
}

function Set-Utf8NoBomFile {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][AllowEmptyString()][string]$Content
    )
    $parent = Split-Path -Parent $Path
    if ($parent) { [IO.Directory]::CreateDirectory($parent) | Out-Null }
    [IO.File]::WriteAllText($Path, $Content, [Text.UTF8Encoding]::new($false))
}

function Write-SidecarRuntimeManifest {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Lock,
        [Parameter(Mandatory)][string]$StageRoot
    )
    $entries = [Collections.Generic.List[object]]::new()
    foreach ($packageName in @('mediamtx', 'ffmpeg')) {
        $package = $Lock.$packageName
        foreach ($entry in @($package.files) + @($package.notices)) {
            $isExternal = [bool]$entry.PSObject.Properties['external_bin']
            $fileName = if ($isExternal) {
                "$($entry.external_bin).exe"
            } else {
                ([string]$entry.destination -replace '\\', '/')
            }
            $entries.Add([ordered]@{
                name = Get-SidecarManifestName -PackageName $packageName -Entry $entry
                file_name = $fileName
                location = Get-SidecarFileLocation -Entry $entry
                url = $package.archive_url
                sha256 = $entry.sha256.ToLowerInvariant()
            })
        }
    }
    $manifest = [ordered]@{
        schema = 1
        target = $Lock.target
        generated_by = 'scripts/fetch-sidecars.ps1'
        sidecars = $entries
    }
    $manifestDir = Join-Path $StageRoot 'sidecars'
    [IO.Directory]::CreateDirectory($manifestDir) | Out-Null
    Set-Utf8NoBomFile -Path (Join-Path $manifestDir 'sidecars.json') -Content ($manifest | ConvertTo-Json -Depth 10)
}

function Test-StagedSidecarBundle {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Lock,
        [Parameter(Mandatory)][string]$StageDirectory,
        [Parameter(Mandatory)][string]$Target
    )
    $manifestPath = Join-Path $StageDirectory 'sidecars/sidecars.json'
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        throw "Staged runtime manifest is missing: $manifestPath"
    }
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json -Depth 10
    if ($manifest.schema -ne 1) { throw "Unsupported runtime manifest schema: $($manifest.schema)" }
    if ($manifest.target -ne $Target) { throw "Runtime manifest target $($manifest.target) does not match $Target" }

    $manifestEntries = @{}
    foreach ($entry in @($manifest.sidecars)) {
        if ($manifestEntries.ContainsKey($entry.name)) { throw "Duplicate runtime manifest entry: $($entry.name)" }
        if ([string]::IsNullOrWhiteSpace($entry.file_name)) { throw "Runtime manifest entry $($entry.name) has no file_name" }
        $normalized = $entry.file_name -replace '\\', '/'
        if ([IO.Path]::IsPathRooted($entry.file_name) -or
            $normalized -match '^[A-Za-z]:' -or
            $normalized.StartsWith('//') -or
            $normalized -match '(^|/)\.\.(/|$)') {
            throw "Runtime manifest entry $($entry.name) has an unsafe file_name: $($entry.file_name)"
        }
        Assert-SidecarSha256 -Value $entry.sha256 -Label "$($entry.name) manifest sha256"
        $manifestEntries[$entry.name] = $entry
    }

    $expectedCount = 0
    foreach ($packageName in @('mediamtx', 'ffmpeg')) {
        foreach ($entry in @($Lock.$packageName.files) + @($Lock.$packageName.notices)) {
            $expectedCount++
            $isExternal = [bool]$entry.PSObject.Properties['external_bin']
            $name = Get-SidecarManifestName -PackageName $packageName -Entry $entry
            if (-not $manifestEntries.ContainsKey($name)) {
                throw "Runtime manifest is missing entry '$name'"
            }
            $manifestEntry = $manifestEntries[$name]
            if ($manifestEntry.sha256.ToLowerInvariant() -ne $entry.sha256.ToLowerInvariant()) {
                throw "Runtime manifest SHA-256 mismatch for '$name'"
            }

            $expectedFileName = if ($isExternal) {
                "$($entry.external_bin).exe"
            } else {
                ([string]$entry.destination -replace '\\', '/')
            }
            $expectedLocation = if ($isExternal) { 'executable' } else { 'resource' }
            $hasFileName = [bool]$manifestEntry.PSObject.Properties['file_name']
            $actualFileName = if ($hasFileName) { [string]$manifestEntry.file_name } else { '<missing>' }
            if (-not $hasFileName -or $actualFileName -ne $expectedFileName) {
                throw "Runtime manifest file_name mismatch for '$name': expected '$expectedFileName', got '$actualFileName'"
            }
            $hasLocation = [bool]$manifestEntry.PSObject.Properties['location']
            $actualLocation = if ($hasLocation) { [string]$manifestEntry.location } else { '<missing>' }
            if (-not $hasLocation -or $actualLocation -ne $expectedLocation) {
                throw "Runtime manifest location mismatch for '$name': expected '$expectedLocation', got '$actualLocation'"
            }

            # Resolve the staged payload from the lock, then prove the manifest's
            # install-relative identity maps to that same staged file.
            $staged = Get-StagedPath -StageDirectory $StageDirectory -Entry $entry -Target $Target
            if (-not (Test-Path -LiteralPath $staged -PathType Leaf)) {
                throw "Staged sidecar file is missing: $staged"
            }
            $manifestStaged = if ($expectedLocation -eq 'executable') {
                $baseName = [IO.Path]::GetFileNameWithoutExtension($expectedFileName)
                Join-Path $StageDirectory "binaries/$baseName-$Target.exe"
            } else {
                Join-Path $StageDirectory ($expectedFileName -replace '/', [IO.Path]::DirectorySeparatorChar)
            }
            if ([IO.Path]::GetFullPath($manifestStaged) -ne [IO.Path]::GetFullPath($staged)) {
                throw "Runtime manifest path mismatch for '$name': expected '$staged', got '$manifestStaged'"
            }
            $actual = Get-LowerSha256 -Path $staged
            if ($actual -ne $entry.sha256.ToLowerInvariant()) {
                throw "Staged sidecar SHA-256 mismatch for ${staged}: expected $($entry.sha256), got $actual"
            }
        }
    }
    if ($manifestEntries.Count -ne $expectedCount) {
        throw "Runtime manifest has $($manifestEntries.Count) entries but the lock expects $expectedCount"
    }
    return [pscustomobject]@{
        ok = $true
        manifest = $manifestPath
        files = $expectedCount
    }
}

function Publish-GeneratedSidecarStage {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$SourceRoot,
        [Parameter(Mandatory)][string]$DestinationRoot,
        [switch]$Clean
    )
    $destination = [IO.Path]::GetFullPath($DestinationRoot)
    [IO.Directory]::CreateDirectory($destination) | Out-Null
    foreach ($directory in @('binaries', 'sidecars', 'licenses')) {
        $source = Join-Path $SourceRoot $directory
        if (-not (Test-Path -LiteralPath $source -PathType Container)) { continue }
        $target = Join-Path $destination $directory
        $marker = Join-Path $target '.habiff-cast-sidecars-generated'
        if (Test-Path -LiteralPath $target) {
            if (-not (Test-Path -LiteralPath $marker -PathType Leaf)) {
                throw "Refusing to replace unmanaged staging directory: $target"
            }
            Remove-Item -LiteralPath $target -Recurse -Force
        }
        Copy-Item -LiteralPath $source -Destination $target -Recurse -Force
        Set-Utf8NoBomFile -Path (Join-Path $target '.habiff-cast-sidecars-generated') -Content 'Generated by scripts/fetch-sidecars.ps1. Safe to delete.'
    }
    if ($Clean) {
        foreach ($directory in @('binaries', 'sidecars', 'licenses')) {
            $target = Join-Path $destination $directory
            $marker = Join-Path $target '.habiff-cast-sidecars-generated'
            if ((Test-Path -LiteralPath $target) -and -not (Test-Path -LiteralPath $marker)) {
                throw "Refusing to clean unmanaged staging directory: $target"
            }
        }
    }
}

function Invoke-SidecarBundleStaging {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$LockPath,
        [Parameter(Mandatory)][string]$CacheDirectory,
        [Parameter(Mandatory)][string]$StageDirectory,
        [switch]$Offline,
        [switch]$ForceDownload,
        [switch]$Clean
    )
    $lock = Get-SidecarLock -LockPath $LockPath
    Assert-SidecarLock -Lock $lock
    $cache = [IO.Path]::GetFullPath($CacheDirectory)
    [IO.Directory]::CreateDirectory($cache) | Out-Null
    $tempStage = Join-Path ([IO.Path]::GetTempPath()) ("habiff-cast-sidecar-stage-" + [guid]::NewGuid().ToString('N'))
    [IO.Directory]::CreateDirectory($tempStage) | Out-Null
    try {
        foreach ($name in @('mediamtx', 'ffmpeg')) {
            $package = $lock.$name
            if (-not $Offline) {
                $upstreamHash = Get-UpstreamArchiveSha256 -Package $package -CacheDirectory $cache -Name $name
                if ($null -ne $upstreamHash -and $upstreamHash -ne $package.archive_sha256.ToLowerInvariant()) {
                    throw "$name upstream archive SHA-256 $upstreamHash does not match the reviewed lock value $($package.archive_sha256)"
                }
            }
            $archivePath = Join-Path $cache $package.archive_file
            $needsDownload = $ForceDownload -or -not (Test-Path -LiteralPath $archivePath -PathType Leaf)
            if (-not $needsDownload) {
                $cachedHash = Get-LowerSha256 -Path $archivePath
                if ($cachedHash -ne $package.archive_sha256.ToLowerInvariant()) {
                    if ($Offline) {
                        throw "$name cached archive SHA-256 mismatch (expected $($package.archive_sha256), got $cachedHash)"
                    }
                    $needsDownload = $true
                }
            }
            if ($needsDownload) {
                if ($Offline) { throw "$name archive is missing from the offline cache: $archivePath" }
                Save-HttpsFile -Url $package.archive_url -Destination $archivePath
            }
            $archiveHash = Get-LowerSha256 -Path $archivePath
            if ($archiveHash -ne $package.archive_sha256.ToLowerInvariant()) {
                throw "$name archive SHA-256 mismatch (expected $($package.archive_sha256), got $archiveHash)"
            }
            Expand-SelectedSidecarArchive -ArchivePath $archivePath -Package $package -DestinationRoot $tempStage -Name $name -Target $lock.target
        }
        Write-SidecarRuntimeManifest -Lock $lock -StageRoot $tempStage
        $null = Test-StagedSidecarBundle -Lock $lock -StageDirectory $tempStage -Target $lock.target
        Publish-GeneratedSidecarStage -SourceRoot $tempStage -DestinationRoot $StageDirectory -Clean:$Clean
        return Test-StagedSidecarBundle -Lock $lock -StageDirectory $StageDirectory -Target $lock.target
    }
    finally {
        if (Test-Path -LiteralPath $tempStage) { Remove-Item -LiteralPath $tempStage -Recurse -Force }
    }
}