//! Supervised MediaMTX/FFmpeg runtime for the desktop shell.
//!
//! MediaMTX is the only long-running child. FFmpeg is a one-shot tool and is
//! reported from a bounded `-version` probe rather than being presented as a
//! healthy daemon. All paths are resolved from the installed Tauri layout, so
//! development, staged and installed bundles use the same code path.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cast_bootstrap::{
    ffmpeg_library_env, find_sidecar_manifest, load_sidecar_manifest_file,
    resolve_sidecar_entry_path, verify_sha256_file, write_mediamtx_config, SidecarConfig,
    SidecarHealth, SidecarManifest, SidecarSpec, SidecarSupervisor,
};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::timeout;

const FFMPEG_PROBE_INTERVAL: Duration = Duration::from_secs(30);
const FFMPEG_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug)]
enum BoundedProbeError {
    Io(std::io::Error),
    TimedOut,
}

/// Run a spawned probe under a hard deadline. `kill_on_drop` ensures dropping
/// the `wait_with_output()` future on timeout terminates the probe instead of
/// leaving an orphan. `on_spawn` lets tests observe the exact child PID without
/// racing other test processes.
async fn bounded_probe_output(
    command: &mut Command,
    limit: Duration,
    on_spawn: impl FnOnce(u32),
) -> Result<std::process::Output, BoundedProbeError> {
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return Err(BoundedProbeError::Io(err)),
    };
    if let Some(pid) = child.id() {
        on_spawn(pid);
    }
    match timeout(limit, child.wait_with_output()).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(err)) => Err(BoundedProbeError::Io(err)),
        Err(_) => Err(BoundedProbeError::TimedOut),
    }
}

fn ffmpeg_probe_command(path: &Path, library_dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(path);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in ffmpeg_library_env(library_dir) {
        command.env(key, value);
    }
    command
}

/// Filesystem roots for one installed/staged application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRuntimePaths {
    pub executable_dir: PathBuf,
    pub resource_dir: PathBuf,
    pub app_data_dir: PathBuf,
    /// Optional exact manifest override, used by tests and diagnostics.
    pub manifest_path: Option<PathBuf>,
}

impl MediaRuntimePaths {
    pub fn new(
        executable_dir: impl Into<PathBuf>,
        resource_dir: impl Into<PathBuf>,
        app_data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            executable_dir: executable_dir.into(),
            resource_dir: resource_dir.into(),
            app_data_dir: app_data_dir.into(),
            manifest_path: None,
        }
    }

    pub fn with_manifest_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.manifest_path = Some(path.into());
        self
    }

    pub fn manifest_path(&self) -> Option<PathBuf> {
        self.manifest_path.clone().or_else(|| {
            find_sidecar_manifest(&self.executable_dir, &self.resource_dir)
        })
    }
}

/// Health of a one-shot media tool such as FFmpeg.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaToolHealth {
    pub name: String,
    pub available: bool,
    pub healthy: bool,
    pub version: Option<String>,
    pub detail: String,
}

impl MediaToolHealth {
    fn unavailable(detail: impl Into<String>) -> Self {
        Self {
            name: "ffmpeg".to_string(),
            available: false,
            healthy: false,
            version: None,
            detail: detail.into(),
        }
    }
}

/// Aggregate sidecar state exposed to the Director UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaRuntimeState {
    Stopped,
    Healthy,
    Degraded,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaRuntimeStatus {
    pub state: MediaRuntimeState,
    pub message: String,
    pub mediamtx: Option<SidecarHealth>,
    pub ffmpeg: MediaToolHealth,
    pub manifest_path: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub pids: Vec<u32>,
}

struct RuntimeInner {
    paths: MediaRuntimePaths,
    supervisor: SidecarSupervisor,
    started: bool,
    config_path: Option<PathBuf>,
    manifest_path: Option<PathBuf>,
    mediamtx_health: Option<SidecarHealth>,
    ffmpeg: MediaToolHealth,
    ffmpeg_path: Option<PathBuf>,
    ffmpeg_checksum: Option<String>,
    ffmpeg_library_dir: PathBuf,
    last_ffmpeg_probe: Option<Instant>,
    last_error: Option<String>,
}

impl RuntimeInner {
    fn new(paths: MediaRuntimePaths) -> Self {
        let ffmpeg_library_dir = paths.resource_dir.join("sidecars");
        Self {
            paths,
            supervisor: SidecarSupervisor::new(),
            started: false,
            config_path: None,
            manifest_path: None,
            mediamtx_health: None,
            ffmpeg: MediaToolHealth::unavailable("FFmpeg has not been probed yet"),
            ffmpeg_path: None,
            ffmpeg_checksum: None,
            ffmpeg_library_dir,
            last_ffmpeg_probe: None,
            last_error: None,
        }
    }

    fn entry_by_name<'a>(
        entries: &'a [SidecarManifest],
        name: &str,
    ) -> Option<&'a SidecarManifest> {
        entries.iter().find(|entry| entry.name == name)
    }

    /// Resolve and verify every manifest entry, write writable MediaMTX config,
    /// and prepare (but do not start) the MediaMTX supervisor.
    fn prepare(&mut self) -> Result<(), String> {
        let manifest_path = self
            .paths
            .manifest_path()
            .ok_or_else(|| "sidecar manifest was not found in the install layout".to_string())?;
        let entries = load_sidecar_manifest_file(&manifest_path)?;
        let executable_dir = &self.paths.executable_dir;
        let resource_dir = &self.paths.resource_dir;

        let mut resolved = Vec::with_capacity(entries.len());
        for entry in &entries {
            let path =
                resolve_sidecar_entry_path(entry, executable_dir, resource_dir, &manifest_path)?;
            if !path.is_file() {
                return Err(format!(
                    "{} is missing ({})",
                    entry.name,
                    path.display()
                ));
            }
            match verify_sha256_file(&path, &entry.sha256) {
                Ok(true) => {}
                Ok(false) => {
                    return Err(format!(
                        "{} checksum mismatch ({})",
                        entry.name,
                        path.display()
                    ));
                }
                Err(err) => {
                    return Err(format!("{} is unreadable: {err}", path.display()));
                }
            }
            resolved.push((entry, path));
        }

        let mediamtx_entry = Self::entry_by_name(&entries, "mediamtx")
            .ok_or_else(|| "sidecar manifest has no mediamtx entry".to_string())?;
        let ffmpeg_entry = Self::entry_by_name(&entries, "ffmpeg")
            .ok_or_else(|| "sidecar manifest has no ffmpeg entry".to_string())?;
        let mediamtx_path = resolved
            .iter()
            .find(|(entry, _)| entry.name == mediamtx_entry.name)
            .map(|(_, path)| path.clone())
            .ok_or_else(|| "mediamtx path could not be resolved".to_string())?;
        let ffmpeg_path = resolved
            .iter()
            .find(|(entry, _)| entry.name == ffmpeg_entry.name)
            .map(|(_, path)| path.clone())
            .ok_or_else(|| "ffmpeg path could not be resolved".to_string())?;

        if let Some(dll_dir) = resolved
            .iter()
            .find(|(entry, path)| {
                entry.location == cast_bootstrap::SidecarFileLocation::Resource
                    && path.extension().and_then(|ext| ext.to_str()) == Some("dll")
            })
            .and_then(|(_, path)| path.parent().map(Path::to_path_buf))
        {
            self.ffmpeg_library_dir = dll_dir;
        }

        let config_path = write_mediamtx_config(
            &self.paths.app_data_dir.join("sidecars"),
            &SidecarConfig::default(),
        )
        .map_err(|err| format!("cannot write MediaMTX config: {err}"))?;

        let mut supervisor = SidecarSupervisor::new();
        supervisor.add(
            SidecarSpec::new(
                "mediamtx",
                mediamtx_path.to_string_lossy(),
                vec![config_path.to_string_lossy().into_owned()],
            )
            .with_health_port(8889)
            .with_checksum(mediamtx_entry.sha256.clone()),
        );

        self.supervisor = supervisor;
        self.config_path = Some(config_path);
        self.manifest_path = Some(manifest_path);
        self.ffmpeg_path = Some(ffmpeg_path);
        self.ffmpeg_checksum = Some(ffmpeg_entry.sha256.clone());
        self.mediamtx_health = None;
        self.ffmpeg = MediaToolHealth::unavailable("FFmpeg has not been probed yet");
        self.last_ffmpeg_probe = None;
        self.last_error = None;
        Ok(())
    }

    async fn probe_ffmpeg(&mut self) {
        self.last_ffmpeg_probe = Some(Instant::now());
        let Some(path) = self.ffmpeg_path.clone() else {
            self.ffmpeg = MediaToolHealth::unavailable("FFmpeg path is not resolved");
            return;
        };
        if !path.is_file() {
            self.ffmpeg = MediaToolHealth::unavailable(format!(
                "FFmpeg executable is missing ({})",
                path.display()
            ));
            return;
        }
        if let Some(expected) = &self.ffmpeg_checksum {
            match verify_sha256_file(&path, expected) {
                Ok(true) => {}
                Ok(false) => {
                    self.ffmpeg = MediaToolHealth::unavailable(format!(
                        "FFmpeg checksum mismatch ({})",
                        path.display()
                    ));
                    return;
                }
                Err(err) => {
                    self.ffmpeg = MediaToolHealth::unavailable(format!(
                        "FFmpeg is unreadable: {err}"
                    ));
                    return;
                }
            }
        }

        let mut command = ffmpeg_probe_command(&path, &self.ffmpeg_library_dir, &["-version"]);
        match bounded_probe_output(&mut command, FFMPEG_PROBE_TIMEOUT, |_| {}).await {
            Ok(output) if output.status.success() => {
                let mut text = String::from_utf8_lossy(&output.stdout).to_string();
                text.push_str(&String::from_utf8_lossy(&output.stderr));
                let version = text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| line.trim().to_string());
                self.ffmpeg = MediaToolHealth {
                    name: "ffmpeg".to_string(),
                    available: true,
                    healthy: true,
                    version,
                    detail: format!("FFmpeg probe succeeded ({})", path.display()),
                };
            }
            Ok(output) => {
                self.ffmpeg = MediaToolHealth::unavailable(format!(
                    "FFmpeg exited with status {} ({})",
                    output.status,
                    path.display()
                ));
            }
            Err(BoundedProbeError::Io(err)) => {
                self.ffmpeg = MediaToolHealth::unavailable(format!(
                    "FFmpeg failed to start: {err}"
                ));
            }
            Err(BoundedProbeError::TimedOut) => {
                self.ffmpeg = MediaToolHealth::unavailable("FFmpeg probe timed out");
            }
        }
    }

    async fn refresh_health(&mut self) {
        if !self.started {
            return;
        }
        let mut health = self.supervisor.health_check_all().await;
        if health.iter().any(|entry| !entry.running) {
            match self.supervisor.restart_failed().await {
                Ok(_) => {
                    health = self.supervisor.health_check_all().await;
                }
                Err(err) => self.last_error = Some(format!("MediaMTX restart failed: {err}")),
            }
        }
        self.mediamtx_health = health.into_iter().find(|entry| entry.name == "mediamtx");
        let probe_due = self
            .last_ffmpeg_probe
            .map(|last| last.elapsed() >= FFMPEG_PROBE_INTERVAL)
            .unwrap_or(true);
        if probe_due {
            self.probe_ffmpeg().await;
        }
    }

    fn status(&self) -> MediaRuntimeStatus {
        let state = if !self.started {
            if self.last_error.is_some() {
                MediaRuntimeState::Unavailable
            } else {
                MediaRuntimeState::Stopped
            }
        } else {
            match &self.mediamtx_health {
                Some(health) if health.running && health.healthy && self.ffmpeg.healthy => {
                    MediaRuntimeState::Healthy
                }
                Some(health) if health.running => MediaRuntimeState::Degraded,
                _ => MediaRuntimeState::Unavailable,
            }
        };
        let message = match state {
            MediaRuntimeState::Stopped => self
                .last_error
                .clone()
                .unwrap_or_else(|| "Media sidecars are stopped".to_string()),
            MediaRuntimeState::Healthy => {
                "MediaMTX is healthy and FFmpeg is available".to_string()
            }
            MediaRuntimeState::Degraded => {
                let mut reasons = Vec::new();
                if let Some(health) = &self.mediamtx_health {
                    if !health.healthy {
                        reasons.push("MediaMTX is running but its health port is not ready".to_string());
                    }
                }
                if !self.ffmpeg.healthy {
                    reasons.push(self.ffmpeg.detail.clone());
                }
                if reasons.is_empty() {
                    "Media sidecars are degraded".to_string()
                } else {
                    reasons.join("; ")
                }
            }
            MediaRuntimeState::Unavailable => self
                .last_error
                .clone()
                .unwrap_or_else(|| "MediaMTX is not running".to_string()),
        };
        MediaRuntimeStatus {
            state,
            message,
            mediamtx: self.mediamtx_health.clone(),
            ffmpeg: self.ffmpeg.clone(),
            manifest_path: self.manifest_path.clone(),
            config_path: self.config_path.clone(),
            pids: self.supervisor.running_pids(),
        }
    }
}

/// Cloneable handle managed by Tauri and used by the health command.
#[derive(Clone)]
pub struct SidecarRuntime {
    inner: std::sync::Arc<Mutex<RuntimeInner>>,
}

impl SidecarRuntime {
    pub fn new(paths: MediaRuntimePaths) -> Self {
        Self {
            inner: std::sync::Arc::new(Mutex::new(RuntimeInner::new(paths))),
        }
    }

    pub async fn start(&self) -> MediaRuntimeStatus {
        let mut inner = self.inner.lock().await;
        if inner.started {
            return inner.status();
        }
        if let Err(err) = inner.prepare() {
            inner.last_error = Some(err);
            inner.started = false;
            return inner.status();
        }
        match inner.supervisor.start("mediamtx").await {
            Ok(_) => {
                inner.started = true;
                inner.last_error = None;
                inner.refresh_health().await;
            }
            Err(err) => {
                inner.last_error = Some(format!("MediaMTX failed to start: {err}"));
                inner.started = false;
                inner.supervisor.shutdown_all().await;
            }
        }
        inner.status()
    }

    pub async fn health(&self) -> MediaRuntimeStatus {
        let mut inner = self.inner.lock().await;
        inner.refresh_health().await;
        inner.status()
    }

    pub async fn shutdown(&self) -> MediaRuntimeStatus {
        let mut inner = self.inner.lock().await;
        inner.supervisor.shutdown_all().await;
        inner.started = false;
        inner.mediamtx_health = None;
        inner.last_error = None;
        inner.status()
    }

    /// Run a lightweight supervisor loop until the runtime is stopped.
    pub async fn monitor(self) {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let mut inner = self.inner.lock().await;
            if inner.started {
                inner.refresh_health().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_manifest(dir: &Path, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("sidecars.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[tokio::test]
    async fn runtime_reports_unavailable_without_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = SidecarRuntime::new(MediaRuntimePaths::new(
            dir.path().join("bin"),
            dir.path().join("resources"),
            dir.path().join("data"),
        ));
        let status = runtime.start().await;
        assert_eq!(status.state, MediaRuntimeState::Unavailable);
        assert!(status.message.contains("manifest"));
        assert!(!status.ffmpeg.healthy);
        assert!(status.pids.is_empty());
    }

    #[test]
    fn runtime_paths_prefer_explicit_manifest_override() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = write_manifest(
            dir.path(),
            r#"{"sidecars":[]}"#,
        );
        let paths = MediaRuntimePaths::new(
            dir.path().join("bin"),
            dir.path().join("resources"),
            dir.path().join("data"),
        )
        .with_manifest_path(&manifest);
        assert_eq!(paths.manifest_path(), Some(manifest));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn bounded_ffmpeg_probe_timeout_kills_spawned_process() {
        let dir = tempfile::tempdir().unwrap();
        let library_dir = dir.path().to_path_buf();
        let (child_tx, child_rx) = tokio::sync::oneshot::channel();
        let probe = tokio::spawn(async move {
            let mut command = ffmpeg_probe_command(
                Path::new("C:\\Windows\\System32\\ping.exe"),
                &library_dir,
                &["-t", "127.0.0.1"],
            );
            bounded_probe_output(&mut command, Duration::from_secs(3), move |pid| {
                let _ = child_tx.send(pid);
            })
            .await
        });

        let child = timeout(Duration::from_secs(2), child_rx)
            .await
            .expect("probe should spawn a direct child before the deadline")
            .expect("probe should report its child PID");
        let result = probe.await.unwrap();
        assert!(matches!(result, Err(BoundedProbeError::TimedOut)));
        let deadline = Instant::now() + Duration::from_secs(3);
        while cast_bootstrap::process_alive(child) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !cast_bootstrap::process_alive(child),
            "timed-out FFmpeg probe process {child} must be killed"
        );
    }

    #[test]
    fn runtime_paths_find_legacy_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("resources/sidecars");
        let manifest = write_manifest(&legacy, r#"{"sidecars":[]}"#);
        let paths = MediaRuntimePaths::new(
            dir.path().join("bin"),
            dir.path().join("resources"),
            dir.path().join("data"),
        );
        assert_eq!(paths.manifest_path(), Some(manifest));
    }
}