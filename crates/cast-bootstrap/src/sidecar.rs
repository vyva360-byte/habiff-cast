//! Sidecar supervisor for bundled MediaMTX and FFmpeg binaries.
//!
//! The supervisor starts each sidecar with `kill_on_drop`, health-checks it
//! (process alive + optional TCP port), restarts failed sidecars with
//! exponential backoff, and guarantees clean shutdown with zero orphan
//! processes.

use std::collections::HashSet;
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::{Child, Command};

// ---------------------------------------------------------------------------
// Checksums
// ---------------------------------------------------------------------------

/// Lowercase hex SHA-256 of a byte slice.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let data = std::fs::read(path)?;
    Ok(sha256_hex(&data))
}

/// Verify a file against an expected SHA-256 hex digest (case-insensitive).
pub fn verify_sha256_file(path: &Path, expected_hex: &str) -> std::io::Result<bool> {
    let actual = sha256_file(path)?;
    Ok(actual.eq_ignore_ascii_case(expected_hex.trim()))
}

// ---------------------------------------------------------------------------
// Backoff + black frame detection
// ---------------------------------------------------------------------------

/// Exponential restart backoff: 250 ms, 500 ms, 1 s, 2 s, 4 s, 8 s (capped).
pub fn restart_backoff(attempt: u32) -> Duration {
    let factor = 1u64 << attempt.min(5);
    Duration::from_millis(250u64.saturating_mul(factor).min(8000))
}

/// Detects a sustained black observer feed (black-frame detection guardrail).
///
/// Feed the average luma (0-255) of each sampled frame with its timestamp.
/// Once the average stays at or below `threshold` for at least `hold_ms`,
/// `observe` returns true until a non-black sample arrives.
#[derive(Debug, Clone)]
pub struct BlackFrameDetector {
    threshold: u8,
    hold_ms: u64,
    black_since_ms: Option<i64>,
}

impl BlackFrameDetector {
    pub fn new(threshold: u8, hold_ms: u64) -> Self {
        Self {
            threshold,
            hold_ms,
            black_since_ms: None,
        }
    }

    pub fn default_observer() -> Self {
        Self::new(16, 2000)
    }

    pub fn observe(&mut self, avg_luma: u8, now_ms: i64) -> bool {
        if avg_luma <= self.threshold {
            match self.black_since_ms {
                None => {
                    self.black_since_ms = Some(now_ms);
                    false
                }
                Some(since) => now_ms.saturating_sub(since) >= self.hold_ms as i64,
            }
        } else {
            self.black_since_ms = None;
            false
        }
    }

    pub fn reset(&mut self) {
        self.black_since_ms = None;
    }
}

// ---------------------------------------------------------------------------
// MediaMTX configuration
// ---------------------------------------------------------------------------

/// Sidecar configuration rendered into the MediaMTX YAML file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarConfig {
    /// SRT ingest port (UDP), default 8890.
    pub srt_port: u16,
    /// WebRTC preview port (TCP), default 8889.
    pub webrtc_port: u16,
    /// Number of observer paths (`observer-01` .. `observer-NN`), default 16.
    pub observers: u8,
    /// Enable the local MediaMTX API (default true, 127.0.0.1:9997).
    pub api: bool,
}

impl Default for SidecarConfig {
    fn default() -> Self {
        Self {
            srt_port: 8890,
            webrtc_port: 8889,
            observers: 16,
            api: true,
        }
    }
}

/// Render the MediaMTX sidecar configuration for SRT ingest + WebRTC preview.
pub fn render_mediamtx_config(config: &SidecarConfig) -> String {
    let mut out = String::new();
    out.push_str("# HABIFF CAST - MediaMTX sidecar (SRT ingest for observer feeds, WebRTC preview)\n");
    out.push_str("logLevel: info\n");
    out.push_str("rtsp: no\n");
    out.push_str("rtmp: no\n");
    out.push_str("hls: no\n");
    out.push_str(&format!("api: {}\n", if config.api { "yes" } else { "no" }));
    if config.api {
        out.push_str("apiAddress: 127.0.0.1:9997\n");
    }
    out.push_str("webrtc: yes\n");
    out.push_str(&format!("webrtcAddress: :{}\n", config.webrtc_port));
    out.push_str("webrtcAllowOrigins: ['*']\n");
    out.push_str("srt: yes\n");
    out.push_str(&format!("srtAddress: :{}\n", config.srt_port));
    out.push_str("paths:\n");
    for index in 1..=config.observers.max(1) {
        out.push_str(&format!("  observer-{index:02}:\n    source: publisher\n"));
    }
    out.push_str("  all_others:\n");
    out
}

// ---------------------------------------------------------------------------
// Sidecar specs + manifest
// ---------------------------------------------------------------------------

/// Description of one supervised sidecar process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarSpec {
    pub name: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub health_tcp_port: Option<u16>,
    #[serde(default)]
    pub checksum_sha256: Option<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
}

impl SidecarSpec {
    pub fn new(name: impl Into<String>, program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            name: name.into(),
            program: program.into(),
            args,
            health_tcp_port: None,
            checksum_sha256: None,
            env: Vec::new(),
        }
    }

    pub fn with_health_port(mut self, port: u16) -> Self {
        self.health_tcp_port = Some(port);
        self
    }

    pub fn with_checksum(mut self, sha256_hex: impl Into<String>) -> Self {
        self.checksum_sha256 = Some(sha256_hex.into());
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

/// One entry in the `sidecars.json` manifest shipped with the installer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SidecarFileLocation {
    /// Legacy manifest: resolve relative to the manifest directory.
    #[default]
    Auto,
    /// Tauri externalBin: installed beside the application executable.
    Executable,
    /// DLLs/licenses: installed under the Tauri resource directory.
    Resource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarManifest {
    pub name: String,
    pub file_name: String,
    pub url: String,
    pub sha256: String,
    /// Explicit install location. Older manifests omit this and use `Auto`.
    #[serde(default)]
    pub location: SidecarFileLocation,
}

#[derive(Debug, Deserialize)]
struct SidecarManifestFile {
    sidecars: Vec<SidecarManifest>,
}

fn valid_sha256(value: &str) -> bool {
    let value = value.trim();
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_manifest_entry(entry: &SidecarManifest) -> Result<(), String> {
    if entry.name.trim().is_empty() {
        return Err("sidecar manifest entry name must not be empty".to_string());
    }
    if entry.url.trim().is_empty() {
        return Err(format!(
            "invalid manifest entry `{}`: url must not be empty",
            entry.name
        ));
    }
    if !valid_sha256(&entry.sha256) {
        return Err(format!(
            "invalid manifest entry `{}`: sha256 must be 64 hexadecimal characters",
            entry.name
        ));
    }
    safe_manifest_relative_path(&entry.file_name)
        .map_err(|err| format!("invalid manifest entry `{}`: {err}", entry.name))?;
    Ok(())
}

fn safe_manifest_relative_path(value: &str) -> Result<&Path, String> {
    if value.is_empty() || value.contains('\0') {
        return Err("sidecar file_name must be a non-empty relative path".to_string());
    }
    let normalized = value.replace('\\', "/");
    let bytes = normalized.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if normalized.starts_with('/') || has_drive_prefix {
        return Err(format!("sidecar file_name must be relative: {value}"));
    }
    if normalized
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(format!(
            "sidecar file_name must not contain parent, root or empty components: {value}"
        ));
    }
    Ok(Path::new(value))
}

/// Load a manifest from an exact path.
pub fn load_sidecar_manifest_file(path: &Path) -> Result<Vec<SidecarManifest>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let parsed: SidecarManifestFile =
        serde_json::from_str(&text).map_err(|err| format!("invalid sidecar manifest: {err}"))?;
    let mut identities = HashSet::new();
    for entry in &parsed.sidecars {
        validate_manifest_entry(entry)?;
        let identity = format!(
            "{:?}:{}",
            entry.location,
            entry.file_name.replace('\\', "/").to_ascii_lowercase()
        );
        if !identities.insert(identity) {
            return Err(format!(
                "duplicate sidecar manifest file entry `{}` ({:?})",
                entry.file_name, entry.location
            ));
        }
    }
    Ok(parsed.sidecars)
}

/// Load `sidecars.json` from the legacy sidecar directory.
pub fn load_sidecar_manifest(dir: &Path) -> Result<Vec<SidecarManifest>, String> {
    load_sidecar_manifest_file(&dir.join("sidecars.json"))
}

/// Find the runtime manifest in either the Tauri resource root or a legacy
/// flat sidecar directory. `executable_dir` and `resource_dir` may be equal.
pub fn find_sidecar_manifest(executable_dir: &Path, resource_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        resource_dir.join("sidecars.json"),
        executable_dir.join("sidecars.json"),
        resource_dir.join("sidecars").join("sidecars.json"),
        executable_dir.join("sidecars").join("sidecars.json"),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

/// Resolve one manifest entry against the correct installed root.
///
/// Explicit `executable` entries live next to the application exe (Tauri
/// externalBin strips the target triple and installs there). Explicit
/// `resource` entries live under Tauri's `resource_dir()`. Legacy `auto`
/// entries remain relative to the manifest's own directory.
pub fn resolve_sidecar_entry_path(
    entry: &SidecarManifest,
    executable_dir: &Path,
    resource_dir: &Path,
    manifest_path: &Path,
) -> Result<PathBuf, String> {
    let relative = safe_manifest_relative_path(&entry.file_name)
        .map_err(|err| format!("invalid manifest entry `{}`: {err}", entry.name))?;
    let root = match entry.location {
        SidecarFileLocation::Executable => executable_dir,
        SidecarFileLocation::Resource => resource_dir,
        SidecarFileLocation::Auto => manifest_path.parent().unwrap_or_else(|| Path::new("")),
    };
    Ok(root.join(relative))
}

/// Resolve every manifest entry to an installed path without reading files.
pub fn resolve_sidecar_entries(
    entries: &[SidecarManifest],
    executable_dir: &Path,
    resource_dir: &Path,
    manifest_path: &Path,
) -> Result<Vec<PathBuf>, String> {
    entries
        .iter()
        .map(|entry| resolve_sidecar_entry_path(entry, executable_dir, resource_dir, manifest_path))
        .collect()
}

/// Write a MediaMTX YAML file under a caller-provided writable directory.
/// Returns the path written; the caller decides whether to launch with it.
pub fn write_mediamtx_config(directory: &Path, config: &SidecarConfig) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join("mediamtx.yml");
    std::fs::write(&path, render_mediamtx_config(config))?;
    Ok(path)
}

/// Prepend a directory to a PATH-like value using the platform separator.
pub fn prepend_path_env(directory: &Path, existing: Option<&str>) -> String {
    let mut paths = vec![directory.to_path_buf()];
    if let Some(existing) = existing {
        paths.extend(std::env::split_paths(existing));
    }
    std::env::join_paths(paths)
        .unwrap_or_else(|_| directory.as_os_str().to_owned())
        .to_string_lossy()
        .into_owned()
}

/// Build the FFmpeg process environment so a split Windows install can load
/// the bundled DLLs from the resource directory.
pub fn ffmpeg_library_env(resource_dir: &Path) -> Vec<(String, String)> {
    let key = if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" };
    let existing = std::env::var(key).ok();
    vec![(key.to_string(), prepend_path_env(resource_dir, existing.as_deref()))]
}

// ---------------------------------------------------------------------------
// Supervisor
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error("sidecar `{0}` not found")]
    NotFound(String),
    #[error("sidecar `{name}` failed to start: {source}")]
    Spawn {
        name: String,
        #[source]
        source: std::io::Error,
    },
    #[error("sidecar `{name}` checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Health snapshot for one sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarHealth {
    pub name: String,
    pub running: bool,
    pub healthy: bool,
    pub pid: Option<u32>,
    pub restarts: u32,
}

struct ManagedSidecar {
    spec: SidecarSpec,
    child: Option<Child>,
    pid: Option<u32>,
    restarts: u32,
    ever_started: bool,
}

#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(windows))]
fn kill_process_tree(_pid: u32) {}

/// Kill a process and any children it spawned, then wait for the direct child
/// to be reaped. On Windows, `Child::kill` only terminates the process handle
/// it owns; `taskkill /T` is needed for shell-wrapped or child-spawning tools
/// such as FFmpeg and MediaMTX.
async fn kill_and_reap(child: &mut Child, pid: Option<u32>) {
    if let Some(pid) = pid {
        kill_process_tree(pid);
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
}

/// Supervises bundled sidecars (MediaMTX, FFmpeg) with clean shutdown.
pub struct SidecarSupervisor {
    sidecars: Vec<ManagedSidecar>,
}

impl Default for SidecarSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl SidecarSupervisor {
    pub fn new() -> Self {
        Self {
            sidecars: Vec::new(),
        }
    }

    pub fn add(&mut self, spec: SidecarSpec) {
        self.sidecars.push(ManagedSidecar {
            spec,
            child: None,
            pid: None,
            restarts: 0,
            ever_started: false,
        });
    }

    pub fn specs(&self) -> Vec<&SidecarSpec> {
        self.sidecars.iter().map(|managed| &managed.spec).collect()
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.sidecars.iter().position(|managed| managed.spec.name == name)
    }

    pub fn is_running(&self, name: &str) -> bool {
        self.index_of(name)
            .map(|index| self.sidecars[index].child.is_some())
            .unwrap_or(false)
    }

    pub fn running_pids(&self) -> Vec<u32> {
        self.sidecars.iter().filter_map(|managed| managed.pid).collect()
    }

    /// Start every registered sidecar in order. Stops at the first failure.
    pub async fn start_all(&mut self) -> Result<Vec<u32>, SidecarError> {
        let names: Vec<String> = self
            .sidecars
            .iter()
            .map(|managed| managed.spec.name.clone())
            .collect();
        let mut pids = Vec::new();
        for name in names {
            pids.push(self.start(&name).await?);
        }
        Ok(pids)
    }

    /// Start one sidecar by name. Verifies the SHA-256 checksum first when set.
    pub async fn start(&mut self, name: &str) -> Result<u32, SidecarError> {
        let index = self
            .index_of(name)
            .ok_or_else(|| SidecarError::NotFound(name.to_string()))?;

        if let Some(expected) = self.sidecars[index].spec.checksum_sha256.clone() {
            let program = Path::new(&self.sidecars[index].spec.program);
            if !program.is_file() {
                return Err(SidecarError::ChecksumMismatch {
                    name: name.to_string(),
                    expected,
                    actual: "<file missing>".to_string(),
                });
            }
            let actual = sha256_file(program)?;
            if !actual.eq_ignore_ascii_case(expected.trim()) {
                return Err(SidecarError::ChecksumMismatch {
                    name: name.to_string(),
                    expected,
                    actual,
                });
            }
        }

        let spec = &self.sidecars[index].spec;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args);
        for (key, value) in &spec.env {
            cmd.env(key, value);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let child = cmd.spawn().map_err(|source| SidecarError::Spawn {
            name: name.to_string(),
            source,
        })?;
        let pid = child.id().ok_or_else(|| SidecarError::Spawn {
            name: name.to_string(),
            source: std::io::Error::other("sidecar exited before a PID was assigned"),
        })?;
        let managed = &mut self.sidecars[index];
        managed.child = Some(child);
        managed.pid = Some(pid);
        managed.ever_started = true;
        Ok(pid)
    }

    /// Health-check every sidecar. Exited children are reaped and reported.
    pub async fn health_check_all(&mut self) -> Vec<SidecarHealth> {
        let timeout = Duration::from_millis(150);
        let mut results = Vec::new();
        for managed in &mut self.sidecars {
            let exit_state: Option<bool> = match managed.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(None) => Some(false),
                    Ok(Some(_)) | Err(_) => Some(true),
                },
                None => None,
            };
            if exit_state == Some(true) {
                managed.child = None;
                managed.pid = None;
            }
            let running = exit_state == Some(false);
            let healthy = if running {
                match managed.spec.health_tcp_port {
                    Some(port) => tcp_reachable(port, timeout),
                    None => true,
                }
            } else {
                false
            };
            results.push(SidecarHealth {
                name: managed.spec.name.clone(),
                running,
                healthy,
                pid: managed.pid,
                restarts: managed.restarts,
            });
        }
        results
    }

    /// Restart every sidecar that was started before and is no longer running.
    /// Each restart waits `restart_backoff(restarts)` first.
    pub async fn restart_failed(&mut self) -> Result<Vec<String>, SidecarError> {
        let mut restarted = Vec::new();
        let count = self.sidecars.len();
        for index in 0..count {
            if !self.sidecars[index].ever_started {
                continue;
            }
            let is_running = match self.sidecars[index].child.as_mut() {
                Some(child) => matches!(child.try_wait(), Ok(None)),
                None => false,
            };
            if is_running {
                continue;
            }
            if let Some(mut old_child) = self.sidecars[index].child.take() {
                kill_and_reap(&mut old_child, self.sidecars[index].pid).await;
            }
            self.sidecars[index].pid = None;
            let delay = restart_backoff(self.sidecars[index].restarts);
            tokio::time::sleep(delay).await;
            let name = self.sidecars[index].spec.name.clone();
            self.start(&name).await?;
            self.sidecars[index].restarts += 1;
            restarted.push(name);
        }
        Ok(restarted)
    }

    /// Kill and reap every sidecar. Safe to call repeatedly.
    pub async fn shutdown_all(&mut self) {
        for managed in &mut self.sidecars {
            if let Some(mut child) = managed.child.take() {
                kill_and_reap(&mut child, managed.pid).await;
            }
            managed.pid = None;
        }
    }
}

impl Drop for SidecarSupervisor {
    fn drop(&mut self) {
        for managed in &mut self.sidecars {
            if let Some(mut child) = managed.child.take() {
                if let Some(pid) = managed.pid {
                    kill_process_tree(pid);
                }
                let _ = child.start_kill();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Process / port probes
// ---------------------------------------------------------------------------

/// Find direct child processes on Windows using the built-in Toolhelp snapshot.
#[cfg(windows)]
pub fn child_pids(parent: u32) -> Vec<u32> {
    use std::mem::size_of;

    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage: u32,
        process_id: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_process_id: u32,
        priority_class_base: i32,
        flags: u32,
        image_file_name: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> *mut std::ffi::c_void;
        fn Process32FirstW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let mut children = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot as isize == -1 {
            return children;
        }
        let mut entry = std::mem::zeroed::<ProcessEntry32W>();
        entry.size = size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                if entry.parent_process_id == parent {
                    children.push(entry.process_id);
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    children
}

#[cfg(not(windows))]
pub fn child_pids(_parent: u32) -> Vec<u32> {
    Vec::new()
}

/// TCP reachability probe against 127.0.0.1.
pub fn tcp_reachable(port: u16, timeout: Duration) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, timeout).is_ok()
}

/// True when a local TCP port can be bound (free for use).
pub fn tcp_port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// True when a local UDP port can be bound (free for use, e.g. SRT ingest).
pub fn udp_port_is_free(port: u16) -> bool {
    UdpSocket::bind(("127.0.0.1", port)).is_ok()
}

/// Returns true when the process is alive and not a zombie.
#[cfg(target_os = "linux")]
pub fn process_alive(pid: u32) -> bool {
    let proc_dir = Path::new("/proc").join(pid.to_string());
    if !proc_dir.exists() {
        return false;
    }
    if let Ok(stat) = std::fs::read_to_string(proc_dir.join("stat")) {
        if let Some(index) = stat.rfind(')') {
            if let Some(state) = stat[index + 1..].trim_start().chars().next() {
                return state != 'Z';
            }
        }
    }
    true
}

/// Returns true when the process is alive.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Returns true when the process is alive.
#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    match std::process::Command::new("tasklist")
        .args(["/NH", "/FI", &format!("PID eq {pid}")])
        .output()
    {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            text.contains(&pid.to_string()) && !text.contains("No tasks")
        }
        Err(_) => false,
    }
}

#[cfg(not(any(unix, windows)))]
pub fn process_alive(pid: u32) -> bool {
    let _ = pid;
    false
}
