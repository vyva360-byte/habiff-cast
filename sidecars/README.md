# MediaMTX and FFmpeg sidecars

`lock.json` is the reviewed source of truth for the Windows media runtime. It is intentionally tracked; downloaded archives, extracted executables, DLLs and generated staging output are not.

## Supply-chain rules

- Downloads use immutable HTTPS release URLs only. Redirects must remain HTTPS and no URL may contain userinfo.
- Every archive SHA-256 is pinned in the lock. When an upstream checksum manifest is available, its SHA-256 is pinned too and must agree with the reviewed archive hash.
- Only the files listed in the lock are extracted. ZIP entry names must match exactly, symlink entries are rejected, and every extracted file is hashed before staging succeeds.
- The FFmpeg package is the pinned **LGPL shared** build. Its seven runtime DLLs are bundled beside the FFmpeg resource payload and `LICENSE.txt`; the FFmpeg and FFprobe executables are Tauri `externalBin` entries.
- Staging fails closed. A cached archive, upstream checksum manifest, extracted file or generated runtime manifest that differs from the lock stops the build.

## Stage and verify

From the repository root, on a networked build host:

```powershell
pwsh -NoProfile -File scripts/fetch-sidecars.ps1 -Json
```

The generated files are placed under `apps/desktop/src-tauri/`:

```text
binaries/
  mediamtx-x86_64-pc-windows-msvc.exe
  ffmpeg-x86_64-pc-windows-msvc.exe
  ffprobe-x86_64-pc-windows-msvc.exe
sidecars/
  sidecars.json
  *.dll
licenses/
  mediamtx/LICENSE.txt
  ffmpeg/LICENSE.txt
```

Tauri installs the external binaries beside the application executable and the resources under its resource directory. Runtime discovery checks both places; it does not assume one flat directory.

For a cache-only check (no network access):

```powershell
pwsh -NoProfile -File scripts/fetch-sidecars.ps1 -Offline -Json
```

To discard only generated staging directories and rebuild them:

```powershell
pwsh -NoProfile -File scripts/fetch-sidecars.ps1 -Clean -Json
```

## Tests

`scripts/tests/Test-SidecarBundle.ps1` creates synthetic ZIP archives in a temporary directory. It proves archive hash acceptance/rejection, exact extraction, unsafe-path rejection and runtime manifest validation without downloading third-party binaries.

The Rust tests in `crates/cast-bootstrap/tests/sidecar_tests.rs` cover split installed-path discovery, app-data configuration, checksum rejection and supervised child shutdown on both Windows and Linux. Compile, runtime and installer checks remain AWS-only evidence.

## Updating the pins

1. Obtain new immutable release archives and upstream checksum manifests over HTTPS.
2. Record the archive SHA-256, checksum-manifest SHA-256 (when published), archive root, exact extracted file names, file sizes and SHA-256 values for every executable, DLL and license.
3. Update `lock.json`, run the synthetic tests, then run `scripts/fetch-sidecars.ps1 -ForceDownload` on AWS.
4. Inspect the resulting MSI and NSIS payload before treating the update as verified.

Do not commit an archive, executable, DLL, `.part` file or generated staging directory.