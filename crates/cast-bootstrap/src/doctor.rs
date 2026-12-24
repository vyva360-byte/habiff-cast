//! Dependency Doctor: first-launch preflight checks for the Habiff Cast rig.
//!
//! Checks OBS Studio (>= 28), OBS WebSocket v5 port (4455), NVENC/AV1 encoder
//! availability, BakkesMod SOS plugin, virtual audio cable, local MediaMTX
//! ports (8889/8890), the overlay host port (4880), and bundled sidecar
//! checksums.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sidecar::{
    ffmpeg_library_env, resolve_sidecar_entry_path, sha256_file, tcp_port_is_free, tcp_reachable,
    udp_port_is_free,
};

/// Result of a single preflight check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Skipped,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
            CheckStatus::Skipped => "SKIPPED",
        }
    }
}

/// One preflight check result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub label: String,
    pub status: CheckStatus,
    pub detail: String,
    pub fix_hint: String,
    pub auto_fixable: bool,
}

impl DoctorCheck {
    fn new(
        id: &str,
        label: &str,
        status: CheckStatus,
        detail: impl Into<String>,
        fix_hint: impl Into<String>,
        auto_fixable: bool,
    ) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            status,
            detail: detail.into(),
            fix_hint: fix_hint.into(),
            auto_fixable,
        }
    }
}

/// Full preflight report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub checks: Vec<DoctorCheck>,
    pub generated_at_ms: i64,
}

impl PreflightReport {
    /// A report passes when no check is `Fail`. Warnings do not block.
    pub fn passed(&self) -> bool {
        self.blocking_failures().is_empty()
    }

    pub fn blocking_failures(&self) -> Vec<&DoctorCheck> {
        self.checks
            .iter()
            .filter(|check| check.status == CheckStatus::Fail)
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<&DoctorCheck> {
        self.checks.iter().find(|check| check.id == id)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Habiff Cast Preflight Report\n\n");
        out.push_str(&format!("Generated: {}\n\n", self.generated_at_ms));
        out.push_str(&format!(
            "Result: **{}**\n\n",
            if self.passed() { "PASS" } else { "FAIL" }
        ));
        out.push_str("| Check | Status | Detail | Fix |\n");
        out.push_str("|---|---|---|---|\n");
        for check in &self.checks {
            let fix = if check.status == CheckStatus::Fail || check.status == CheckStatus::Warn {
                check.fix_hint.replace('|', "\\|")
            } else {
                String::new()
            };
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                check.id,
                check.status.as_str(),
                check.detail.replace('|', "\\|"),
                fix
            ));
        }
        out
    }
}

/// Configurable inputs for the doctor. Defaults match a Windows 11 rig.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorConfig {
    pub obs_exe_path: PathBuf,
    pub obs_ws_port: u16,
    pub bakkesmod_plugins_dir: PathBuf,
    pub overlay_port: u16,
    pub webrtc_port: u16,
    pub srt_port: u16,
    pub ffmpeg_path: String,
    pub sidecar_dir: PathBuf,
    /// Optional Tauri resource root. When set, explicit `resource` manifest
    /// entries are resolved here instead of under `sidecar_dir`.
    pub sidecar_resource_dir: Option<PathBuf>,
    /// Optional directory containing Tauri externalBin executables. Defaults
    /// to `sidecar_dir` for legacy/flat layouts.
    pub sidecar_executable_dir: Option<PathBuf>,
    /// Exact runtime manifest path when discovery has already selected one.
    pub sidecar_manifest_path: Option<PathBuf>,
    /// Installed bundles require a manifest; portable test layouts may omit it.
    pub sidecar_manifest_required: bool,
    pub virtual_audio_path: PathBuf,
    pub port_probe_timeout_ms: u64,
    pub obs_min_version: (u32, u32, u32),
    /// Optional known OBS version (for tests or when read from config).
    pub obs_version_override: Option<String>,
    /// Optional `ffmpeg -encoders` output (for tests / cached probe).
    pub ffmpeg_encoders_output: Option<String>,
    /// Bundled DLL directory for the FFmpeg encoder probe.
    pub ffmpeg_library_dir: Option<PathBuf>,
    /// Override host platform detection (for tests).
    pub is_windows: Option<bool>,
}

impl Default for DoctorConfig {
    fn default() -> Self {
        let appdata = std::env::var("APPDATA")
            .unwrap_or_else(|_| r"C:\Users\Default\AppData\Roaming".to_string());
        Self {
            obs_exe_path: PathBuf::from(r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"),
            obs_ws_port: 4455,
            bakkesmod_plugins_dir: PathBuf::from(appdata).join(r"bakkesmod\bakkesmod\plugins"),
            overlay_port: 4880,
            webrtc_port: 8889,
            srt_port: 8890,
            ffmpeg_path: "ffmpeg".to_string(),
            sidecar_dir: PathBuf::from("sidecars"),
            sidecar_resource_dir: None,
            sidecar_executable_dir: None,
            sidecar_manifest_path: None,
            sidecar_manifest_required: false,
            virtual_audio_path: PathBuf::from(r"C:\Program Files\VB-Audio\VirtualCable"),
            port_probe_timeout_ms: 150,
            obs_min_version: (28, 0, 0),
            obs_version_override: None,
            ffmpeg_encoders_output: None,
            ffmpeg_library_dir: None,
            is_windows: None,
        }
    }
}

impl DoctorConfig {
    pub fn windows_host(&self) -> bool {
        self.is_windows.unwrap_or(cfg!(windows))
    }

    /// Resolve the packaged app's sidecar layout without changing the legacy
    /// defaults used by tests and portable installs.
    pub fn with_installed_layout(
        mut self,
        executable_dir: impl Into<PathBuf>,
        resource_dir: impl Into<PathBuf>,
    ) -> Self {
        let executable_dir = executable_dir.into();
        let resource_dir = resource_dir.into();
        self.sidecar_dir = resource_dir.clone();
        self.sidecar_executable_dir = Some(executable_dir);
        self.sidecar_resource_dir = Some(resource_dir);
        self.sidecar_manifest_path = None;
        self.sidecar_manifest_required = true;
        self
    }

    /// Pin Doctor's FFmpeg encoder probe to the verified bundled executable.
    pub fn with_bundled_ffmpeg(mut self, path: impl Into<PathBuf>) -> Self {
        self.ffmpeg_path = path.into().to_string_lossy().into_owned();
        self
    }
}

#[cfg(windows)]
fn read_obs_file_version(path: &Path) -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(file: *const u16, handle: u32, len: u32, data: *mut c_void) -> i32;
        fn VerQueryValueW(
            block: *const c_void,
            sub_block: *const u16,
            value: *mut *mut c_void,
            len: *mut u32,
        ) -> i32;
    }

    #[repr(C)]
    struct VsFixedFileInfo {
        signature: u32,
        struct_version: u32,
        file_version_ms: u32,
        file_version_ls: u32,
        product_version_ms: u32,
        product_version_ls: u32,
        file_flags_mask: u32,
        file_flags: u32,
        file_os: u32,
        file_type: u32,
        file_subtype: u32,
        file_date_ms: u32,
        file_date_ls: u32,
    }

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let mut ignored = 0u32;
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), &mut ignored);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let root: Vec<u16> = "\\".encode_utf16().chain(Some(0)).collect();
        let mut value: *mut c_void = std::ptr::null_mut();
        let mut value_len = 0u32;
        if VerQueryValueW(data.as_ptr().cast(), root.as_ptr(), &mut value, &mut value_len) == 0
            || value.is_null()
            || (value_len as usize) < std::mem::size_of::<VsFixedFileInfo>()
        {
            return None;
        }
        let info = &*(value.cast::<VsFixedFileInfo>());
        Some(format!(
            "{}.{}.{}.{}",
            info.file_version_ms >> 16,
            info.file_version_ms & 0xffff,
            info.file_version_ls >> 16,
            info.file_version_ls & 0xffff
        ))
    }
}

#[cfg(not(windows))]
fn read_obs_file_version(_path: &Path) -> Option<String> {
    None
}

/// Parse the first dotted numeric version in a string, for example
/// `"OBS Studio 29.1.2 (64-bit)"` -> `Some((29, 1, 2))`.
pub fn parse_obs_version(text: &str) -> Option<(u32, u32, u32)> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_digit() {
            let start = index;
            while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
                index += 1;
            }
            let candidate = text[start..index].trim_end_matches('.');
            let mut parts = candidate.split('.').filter(|part| !part.is_empty());
            let major = parts.next()?.parse::<u32>().ok()?;
            let minor = parts
                .next()
                .and_then(|part| part.parse::<u32>().ok())
                .unwrap_or(0);
            let patch = parts
                .next()
                .and_then(|part| part.parse::<u32>().ok())
                .unwrap_or(0);
            return Some((major, minor, patch));
        }
        index += 1;
    }
    None
}

/// True when the version in `found` is at least `min`.
pub fn version_at_least(found: &str, min: (u32, u32, u32)) -> bool {
    match parse_obs_version(found) {
        Some(version) => version >= min,
        None => false,
    }
}

/// Dependency Doctor preflight runner.
#[derive(Debug, Clone)]
pub struct PreflightDoctor {
    config: DoctorConfig,
}

impl PreflightDoctor {
    pub fn new(config: DoctorConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &DoctorConfig {
        &self.config
    }

    /// Run every preflight check and build the report.
    pub fn run_all(&self) -> PreflightReport {
        let checks = vec![
            self.check_os_gpu(),
            self.check_obs_install(),
            self.check_obs_ws(),
            self.check_nvenc(),
            self.check_bakkesmod_sos(),
            self.check_virtual_audio(),
            self.check_overlay_port(),
            self.check_webrtc_port(),
            self.check_srt_port(),
            self.check_sidecar_checksums(),
        ];
        PreflightReport {
            checks,
            generated_at_ms: cast_schema::types::now_ms(),
        }
    }

    fn windows(&self) -> bool {
        self.config.windows_host()
    }

    fn check_os_gpu(&self) -> DoctorCheck {
        if self.windows() {
            DoctorCheck::new(
                "os_gpu",
                "Windows OS & GPU",
                CheckStatus::Pass,
                format!(
                    "Windows host detected ({}); GPU encode availability is probed in nvenc_av1",
                    std::env::consts::OS
                ),
                "",
                false,
            )
        } else {
            DoctorCheck::new(
                "os_gpu",
                "Windows OS & GPU",
                CheckStatus::Warn,
                format!(
                    "Non-Windows host ({}): OBS Studio, NVENC and virtual audio checks are for the Windows broadcast rig",
                    std::env::consts::OS
                ),
                "Run the full preflight on the Windows producer machine",
                false,
            )
        }
    }

    fn check_obs_install(&self) -> DoctorCheck {
        let path = &self.config.obs_exe_path;
        if !path.is_file() {
            let status = if self.windows() {
                CheckStatus::Fail
            } else {
                CheckStatus::Warn
            };
            return DoctorCheck::new(
                "obs_install",
                "OBS Studio >= 28",
                status,
                format!("OBS executable not found at {}", path.display()),
                "Install OBS Studio 28 or newer, or set obs_exe_path to obs64.exe",
                true,
            );
        }
        let version = self
            .config
            .obs_version_override
            .clone()
            .or_else(|| read_obs_file_version(path));
        if let Some(version) = version {
            if version_at_least(&version, self.config.obs_min_version) {
                return DoctorCheck::new(
                    "obs_install",
                    "OBS Studio >= 28",
                    CheckStatus::Pass,
                    format!("OBS found at {} (version {version})", path.display()),
                    "",
                    false,
                );
            }
            let (major, minor, patch) = self.config.obs_min_version;
            let status = if self.windows() {
                CheckStatus::Fail
            } else {
                CheckStatus::Warn
            };
            return DoctorCheck::new(
                "obs_install",
                "OBS Studio >= 28",
                status,
                format!(
                    "OBS version {version} at {} is older than the required {major}.{minor}.{patch}",
                    path.display()
                ),
                "Update OBS Studio to 28 or newer",
                true,
            );
        }
        let status = if self.windows() {
            CheckStatus::Fail
        } else {
            CheckStatus::Warn
        };
        DoctorCheck::new(
            "obs_install",
            "OBS Studio >= 28",
            status,
            format!(
                "OBS executable found at {} but its version could not be verified",
                path.display()
            ),
            "Install a readable OBS Studio 28+ build, or set obs_version_override after verifying the version",
            true,
        )
    }

    fn check_obs_ws(&self) -> DoctorCheck {
        let port = self.config.obs_ws_port;
        let timeout = Duration::from_millis(self.config.port_probe_timeout_ms);
        if tcp_reachable(port, timeout) {
            DoctorCheck::new(
                "obs_ws_v5",
                "OBS WebSocket v5",
                CheckStatus::Pass,
                format!("OBS WebSocket v5 reachable at 127.0.0.1:{port}"),
                "",
                false,
            )
        } else {
            DoctorCheck::new(
                "obs_ws_v5",
                "OBS WebSocket v5",
                CheckStatus::Warn,
                format!("127.0.0.1:{port} is not reachable (OBS not running or WebSocket server disabled)"),
                "Open OBS > Tools > WebSocket Server Settings, enable the server on port 4455, then start OBS",
                false,
            )
        }
    }

    fn check_nvenc(&self) -> DoctorCheck {
        let output = match &self.config.ffmpeg_encoders_output {
            Some(text) => Some(text.clone()),
            None => {
                let mut command = std::process::Command::new(&self.config.ffmpeg_path);
                command.args(["-hide_banner", "-encoders"]);
                if let Some(dir) = &self.config.ffmpeg_library_dir {
                    for (key, value) in ffmpeg_library_env(dir) {
                        command.env(key, value);
                    }
                }
                command.output().ok().map(|out| {
                    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
                    text.push_str(&String::from_utf8_lossy(&out.stderr));
                    text
                })
            }
        };
        let Some(text) = output else {
            return DoctorCheck::new(
                "nvenc_av1",
                "NVENC / AV1 encoders",
                CheckStatus::Warn,
                format!(
                    "Could not run `{}` to probe encoders (FFmpeg sidecar not installed yet)",
                    self.config.ffmpeg_path
                ),
                "Run the dependency bootstrapper to install the verified FFmpeg sidecar, or add ffmpeg to PATH",
                true,
            );
        };
        let mut found = Vec::new();
        for encoder in ["h264_nvenc", "hevc_nvenc", "av1_nvenc"] {
            if text.contains(encoder) {
                found.push(encoder);
            }
        }
        if found.is_empty() {
            DoctorCheck::new(
                "nvenc_av1",
                "NVENC / AV1 encoders",
                CheckStatus::Warn,
                "ffmpeg did not report h264_nvenc, hevc_nvenc or av1_nvenc",
                "Update the NVIDIA driver or OBS Studio so NVENC/AV1 encoders are available",
                true,
            )
        } else {
            DoctorCheck::new(
                "nvenc_av1",
                "NVENC / AV1 encoders",
                CheckStatus::Pass,
                format!("Encoders reported by ffmpeg: {}", found.join(", ")),
                "",
                false,
            )
        }
    }

    fn check_bakkesmod_sos(&self) -> DoctorCheck {
        let dir = &self.config.bakkesmod_plugins_dir;
        if dir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.contains("sos") {
                        return DoctorCheck::new(
                            "bakkesmod_sos",
                            "BakkesMod SOS plugin",
                            CheckStatus::Pass,
                            format!(
                                "SOS plugin found: {} in {}",
                                entry.file_name().to_string_lossy(),
                                dir.display()
                            ),
                            "",
                            false,
                        );
                    }
                }
                let status = if self.windows() {
                    CheckStatus::Fail
                } else {
                    CheckStatus::Warn
                };
                return DoctorCheck::new(
                    "bakkesmod_sos",
                    "BakkesMod SOS plugin",
                    status,
                    format!("No SOS plugin file found in {}", dir.display()),
                    "Install BakkesMod and the SOS plugin (auto-fix downloads it and verifies its SHA-256)",
                    true,
                );
            }
        }
        let status = if self.windows() {
            CheckStatus::Fail
        } else {
            CheckStatus::Warn
        };
        DoctorCheck::new(
            "bakkesmod_sos",
            "BakkesMod SOS plugin",
            status,
            format!("BakkesMod plugins folder not found at {}", dir.display()),
            "Install BakkesMod (bakkesmod.com) and enable the SOS plugin; auto-fix downloads it with SHA-256 verification",
            true,
        )
    }

    fn check_virtual_audio(&self) -> DoctorCheck {
        let path = &self.config.virtual_audio_path;
        if path.exists() {
            DoctorCheck::new(
                "virtual_audio",
                "Virtual audio cable",
                CheckStatus::Pass,
                format!("Virtual audio cable install found at {}", path.display()),
                "",
                false,
            )
        } else {
            DoctorCheck::new(
                "virtual_audio",
                "Virtual audio cable",
                CheckStatus::Warn,
                format!("Virtual audio cable not detected at {}", path.display()),
                "Install VB-CABLE (or equivalent) and route the soundboard bus to OBS Virtual Audio",
                false,
            )
        }
    }

    fn check_overlay_port(&self) -> DoctorCheck {
        let port = self.config.overlay_port;
        if tcp_port_is_free(port) {
            DoctorCheck::new(
                "overlay_port",
                "Local overlay host port",
                CheckStatus::Pass,
                format!("TCP port {port} is free for the local overlay host (http://127.0.0.1:{port})"),
                "",
                false,
            )
        } else {
            DoctorCheck::new(
                "overlay_port",
                "Local overlay host port",
                CheckStatus::Warn,
                format!("TCP port {port} is already in use"),
                "Close the other process using the overlay port, or configure a different overlay port",
                false,
            )
        }
    }

    fn check_webrtc_port(&self) -> DoctorCheck {
        let port = self.config.webrtc_port;
        if tcp_port_is_free(port) {
            DoctorCheck::new(
                "webrtc_port",
                "MediaMTX WebRTC port",
                CheckStatus::Pass,
                format!("TCP port {port} is available for the MediaMTX sidecar"),
                "",
                false,
            )
        } else {
            DoctorCheck::new(
                "webrtc_port",
                "MediaMTX WebRTC port",
                CheckStatus::Warn,
                format!("TCP port {port} is already in use"),
                "Stop the process using port 8889 (or reconfigure MediaMTX) before starting sidecars",
                false,
            )
        }
    }

    fn check_srt_port(&self) -> DoctorCheck {
        let port = self.config.srt_port;
        if udp_port_is_free(port) {
            DoctorCheck::new(
                "srt_port",
                "MediaMTX SRT ingest port",
                CheckStatus::Pass,
                format!("UDP port {port} is available for MediaMTX SRT ingest"),
                "",
                false,
            )
        } else {
            DoctorCheck::new(
                "srt_port",
                "MediaMTX SRT ingest port",
                CheckStatus::Warn,
                format!("UDP port {port} is already in use"),
                "Stop the process using UDP port 8890 (or reconfigure MediaMTX) before starting sidecars",
                false,
            )
        }
    }

    fn check_sidecar_checksums(&self) -> DoctorCheck {
        let dir = &self.config.sidecar_dir;
        let executable_dir = self
            .config
            .sidecar_executable_dir
            .as_deref()
            .unwrap_or(dir);
        let resource_dir = self.config.sidecar_resource_dir.as_deref().unwrap_or(dir);
        let manifest_path = self
            .config
            .sidecar_manifest_path
            .clone()
            .or_else(|| {
                crate::sidecar::find_sidecar_manifest(executable_dir, resource_dir)
            })
            .unwrap_or_else(|| dir.join("sidecars.json"));
        if !manifest_path.is_file() {
            let status = if self.config.sidecar_manifest_required && self.windows() {
                CheckStatus::Fail
            } else if self.windows() {
                CheckStatus::Warn
            } else {
                CheckStatus::Skipped
            };
            return DoctorCheck::new(
                "sidecar_checksums",
                "Sidecar checksums",
                status,
                format!("No sidecar manifest at {}", manifest_path.display()),
                if self.config.sidecar_manifest_required {
                    "Reinstall Habiff Cast so the bundled sidecar manifest is restored"
                } else {
                    ""
                },
                self.config.sidecar_manifest_required,
            );
        }
        let manifest = match crate::sidecar::load_sidecar_manifest_file(&manifest_path) {
            Ok(entries) => entries,
            Err(err) => {
                return DoctorCheck::new(
                    "sidecar_checksums",
                    "Sidecar checksums",
                    CheckStatus::Fail,
                    err,
                    "Restore the sidecar manifest (sidecars.json) shipped with the installer",
                    true,
                )
            }
        };
        if manifest.is_empty() {
            return DoctorCheck::new(
                "sidecar_checksums",
                "Sidecar checksums",
                CheckStatus::Skipped,
                "Sidecar manifest lists no binaries",
                "",
                false,
            );
        }
        let mut problems = Vec::new();
        for entry in &manifest {
            let file_path = match resolve_sidecar_entry_path(
                entry,
                executable_dir,
                resource_dir,
                &manifest_path,
            ) {
                Ok(path) => path,
                Err(err) => {
                    problems.push(err);
                    continue;
                }
            };
            if !file_path.is_file() {
                problems.push(format!(
                    "{} missing ({})",
                    entry.file_name,
                    file_path.display()
                ));
                continue;
            }
            match sha256_file(&file_path) {
                Ok(actual) if actual.eq_ignore_ascii_case(entry.sha256.trim()) => {}
                Ok(actual) => problems.push(format!(
                    "{} checksum mismatch (expected {}, got {})",
                    entry.file_name, entry.sha256, actual
                )),
                Err(err) => problems.push(format!("{} unreadable: {err}", entry.file_name)),
            }
        }
        if problems.is_empty() {
            DoctorCheck::new(
                "sidecar_checksums",
                "Sidecar checksums",
                CheckStatus::Pass,
                format!(
                    "Verified SHA-256 for {} sidecar file(s) from {}",
                    manifest.len(),
                    manifest_path.display()
                ),
                "",
                false,
            )
        } else {
            DoctorCheck::new(
                "sidecar_checksums",
                "Sidecar checksums",
                CheckStatus::Fail,
                problems.join("; "),
                "Run the bootstrapper download again to restore verified sidecars",
                true,
            )
        }
    }
}

/// Convenience: returns true when `path` looks like a sidecar binary directory.
pub fn sidecar_dir_exists(path: &Path) -> bool {
    path.is_dir()
}
