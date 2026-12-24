//! # cast-bootstrap
//!
//! Zero-friction dependency engine for HABIFF CAST:
//! - [`PreflightDoctor`]: checks OBS >= 28, OBS WebSocket v5 port, NVENC/AV1
//!   encoders, BakkesMod SOS plugin, virtual audio cable, MediaMTX ports and
//!   sidecar SHA-256 checksums.
//! - [`SidecarSupervisor`]: starts, health-checks, restarts and cleanly shuts
//!   down bundled MediaMTX and FFmpeg binaries with zero orphan processes.
//!
//! License: MIT OR Apache-2.0. No Azure dependencies.

pub mod doctor;
pub mod sidecar;

pub use doctor::{
    parse_obs_version, version_at_least, CheckStatus, DoctorCheck, DoctorConfig, PreflightDoctor,
    PreflightReport,
};
pub use sidecar::{
    child_pids, ffmpeg_library_env, find_sidecar_manifest, load_sidecar_manifest,
    load_sidecar_manifest_file, prepend_path_env, process_alive, render_mediamtx_config,
    resolve_sidecar_entries, resolve_sidecar_entry_path, restart_backoff, sha256_file,
    sha256_hex, tcp_port_is_free, tcp_reachable, udp_port_is_free, verify_sha256_file,
    write_mediamtx_config, BlackFrameDetector, SidecarConfig, SidecarError,
    SidecarFileLocation, SidecarHealth, SidecarManifest, SidecarSpec, SidecarSupervisor,
};
