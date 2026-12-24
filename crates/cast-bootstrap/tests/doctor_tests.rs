use std::net::{TcpListener, UdpSocket};
use std::path::{Path, PathBuf};

use cast_bootstrap::{
    parse_obs_version, version_at_least, CheckStatus, DoctorConfig, PreflightDoctor,
    PreflightReport, SidecarFileLocation,
};
use tempfile::TempDir;

fn free_tcp_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn free_udp_port() -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.local_addr().unwrap().port()
}

fn windows_rig() -> (TempDir, DoctorConfig, TcpListener) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let obs = root.join("obs-studio/bin/64bit/obs64.exe");
    std::fs::create_dir_all(obs.parent().unwrap()).unwrap();
    std::fs::write(&obs, b"fake obs binary").unwrap();

    let plugins = root.join("bakkesmod/bakkesmod/plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::write(plugins.join("BakkesModSOS.dll"), b"fake sos plugin").unwrap();

    let vad = root.join("VB-Audio/VirtualCable");
    std::fs::create_dir_all(&vad).unwrap();

    let sidecars = root.join("sidecars");
    std::fs::create_dir_all(&sidecars).unwrap();

    let ws_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = DoctorConfig {
        obs_exe_path: obs,
        bakkesmod_plugins_dir: plugins,
        virtual_audio_path: vad,
        sidecar_dir: sidecars,
        obs_ws_port: ws_listener.local_addr().unwrap().port(),
        overlay_port: free_tcp_port(),
        webrtc_port: free_tcp_port(),
        srt_port: free_udp_port(),
        obs_version_override: Some("29.1.2".into()),
        ffmpeg_encoders_output: Some(
            " V....D h264_nvenc              NVIDIA NVENC H.264 encoder\n \
             V....D av1_nvenc               NVIDIA NVENC AV1 encoder\n"
                .into(),
        ),
        is_windows: Some(true),
        ..DoctorConfig::default()
    };
    (dir, config, ws_listener)
}

#[test]
fn doctor_passes_with_fake_windows_rig() {
    let (_dir, config, _ws_listener) = windows_rig();
    let report = PreflightDoctor::new(config).run_all();

    assert!(report.passed(), "report: {}", report.to_markdown());
    assert!(report.blocking_failures().is_empty());

    let ids: Vec<&str> = report.checks.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "os_gpu",
            "obs_install",
            "obs_ws_v5",
            "nvenc_av1",
            "bakkesmod_sos",
            "virtual_audio",
            "overlay_port",
            "webrtc_port",
            "srt_port",
            "sidecar_checksums",
        ]
    );

    for id in [
        "os_gpu",
        "obs_install",
        "obs_ws_v5",
        "nvenc_av1",
        "bakkesmod_sos",
        "virtual_audio",
        "overlay_port",
        "webrtc_port",
        "srt_port",
    ] {
        assert_eq!(
            report.get(id).unwrap().status,
            CheckStatus::Pass,
            "check {id}: {:?}",
            report.get(id)
        );
    }
    assert_eq!(
        report.get("sidecar_checksums").unwrap().status,
        CheckStatus::Skipped
    );
    assert!(report.get("nvenc_av1").unwrap().detail.contains("h264_nvenc"));
    assert!(report.get("nvenc_av1").unwrap().detail.contains("av1_nvenc"));

    // Markdown + JSON report formats.
    let markdown = report.to_markdown();
    assert!(markdown.contains("Result: **PASS**"));
    assert!(markdown.contains("| obs_install | PASS |"));
    let json = report.to_json();
    let parsed: PreflightReport = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, report);
}

#[test]
fn doctor_reports_blocking_failures_on_windows_with_missing_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = DoctorConfig {
        obs_exe_path: root.join("missing/obs64.exe"),
        bakkesmod_plugins_dir: root.join("missing/bakkesmod/plugins"),
        virtual_audio_path: root.join("missing/VB-Audio"),
        sidecar_dir: root.join("missing/sidecars"),
        obs_ws_port: free_tcp_port(),
        overlay_port: free_tcp_port(),
        webrtc_port: free_tcp_port(),
        srt_port: free_udp_port(),
        ffmpeg_encoders_output: Some("Encoders: nothing useful".into()),
        is_windows: Some(true),
        ..DoctorConfig::default()
    };
    let report = PreflightDoctor::new(config).run_all();

    assert!(!report.passed());
    let failures: Vec<&str> = report
        .blocking_failures()
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(failures, vec!["obs_install", "bakkesmod_sos"]);
    assert_eq!(report.get("obs_ws_v5").unwrap().status, CheckStatus::Warn);
    assert_eq!(report.get("nvenc_av1").unwrap().status, CheckStatus::Warn);
    assert_eq!(report.get("virtual_audio").unwrap().status, CheckStatus::Warn);
    assert_eq!(
        report.get("sidecar_checksums").unwrap().status,
        CheckStatus::Skipped
    );
    assert!(report.get("obs_install").unwrap().auto_fixable);
    assert!(report.get("bakkesmod_sos").unwrap().auto_fixable);
    assert!(report.to_markdown().contains("Result: **FAIL**"));
}

#[test]
fn doctor_on_non_windows_warns_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = DoctorConfig {
        obs_exe_path: root.join("missing/obs64.exe"),
        bakkesmod_plugins_dir: root.join("missing/bakkesmod/plugins"),
        virtual_audio_path: root.join("missing/VB-Audio"),
        sidecar_dir: root.join("missing/sidecars"),
        obs_ws_port: free_tcp_port(),
        overlay_port: free_tcp_port(),
        webrtc_port: free_tcp_port(),
        srt_port: free_udp_port(),
        ffmpeg_encoders_output: Some(String::new()),
        is_windows: Some(false),
        ..DoctorConfig::default()
    };
    let report = PreflightDoctor::new(config).run_all();

    assert!(report.passed(), "warnings must not block: {}", report.to_markdown());
    assert_eq!(report.get("os_gpu").unwrap().status, CheckStatus::Warn);
    assert_eq!(report.get("obs_install").unwrap().status, CheckStatus::Warn);
    assert_eq!(report.get("bakkesmod_sos").unwrap().status, CheckStatus::Warn);
    assert!(report.checks.iter().all(|c| c.status != CheckStatus::Fail));
}

#[test]
fn obs_install_version_checks() {
    let (_dir, mut config, _ws) = windows_rig();
    config.obs_version_override = Some("27.2.4".into());
    let report = PreflightDoctor::new(config.clone()).run_all();
    assert_eq!(report.get("obs_install").unwrap().status, CheckStatus::Fail);
    assert!(!report.passed());

    // Old OBS on a non-Windows host is a warning only.
    config.is_windows = Some(false);
    let report = PreflightDoctor::new(config.clone()).run_all();
    assert_eq!(report.get("obs_install").unwrap().status, CheckStatus::Warn);

    // No version override + existing executable without version metadata is
    // fail-closed on Windows (OBS <28 must not pass just because it exists).
    config.is_windows = Some(true);
    config.obs_version_override = None;
    let report = PreflightDoctor::new(config).run_all();
    assert_eq!(report.get("obs_install").unwrap().status, CheckStatus::Fail);
    assert!(report
        .get("obs_install")
        .unwrap()
        .detail
        .contains("could not be verified"));
}

#[test]
fn bakkesmod_plugin_detection() {
    let dir = tempfile::tempdir().unwrap();
    let plugins = dir.path().join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::write(plugins.join("readme.txt"), b"not a plugin").unwrap();

    let (_root, mut config, _ws) = windows_rig();
    config.bakkesmod_plugins_dir = plugins.clone();
    let report = PreflightDoctor::new(config.clone()).run_all();
    assert_eq!(report.get("bakkesmod_sos").unwrap().status, CheckStatus::Fail);
    assert!(report
        .get("bakkesmod_sos")
        .unwrap()
        .detail
        .contains("No SOS plugin"));

    std::fs::write(plugins.join("BakkesMod_SOS_v2.dll"), b"plugin").unwrap();
    let report = PreflightDoctor::new(config).run_all();
    assert_eq!(report.get("bakkesmod_sos").unwrap().status, CheckStatus::Pass);
    assert!(report
        .get("bakkesmod_sos")
        .unwrap()
        .detail
        .contains("BakkesMod_SOS_v2.dll"));
}

#[test]
fn nvenc_encoder_detection_parses_ffmpeg_output() {
    let (_dir, mut config, _ws) = windows_rig();

    config.ffmpeg_encoders_output = Some(" V....D h264_nvenc NVIDIA".into());
    let report = PreflightDoctor::new(config.clone()).run_all();
    let check = report.get("nvenc_av1").unwrap();
    assert_eq!(check.status, CheckStatus::Pass);
    assert!(check.detail.contains("h264_nvenc"));
    assert!(!check.detail.contains("av1_nvenc"));

    config.ffmpeg_encoders_output = Some(" V....D h264_vaapi VAAPI".into());
    let report = PreflightDoctor::new(config.clone()).run_all();
    assert_eq!(report.get("nvenc_av1").unwrap().status, CheckStatus::Warn);

    config.ffmpeg_encoders_output = Some(String::new());
    let report = PreflightDoctor::new(config).run_all();
    assert_eq!(report.get("nvenc_av1").unwrap().status, CheckStatus::Warn);
}

#[test]
fn sidecar_checksum_check_detects_match_and_tamper() {
    let dir = tempfile::tempdir().unwrap();
    let sidecars = dir.path().join("sidecars");
    std::fs::create_dir_all(&sidecars).unwrap();
    std::fs::write(sidecars.join("ffmpeg.bin"), b"abc").unwrap();
    // sha256("abc")
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    std::fs::write(
        sidecars.join("sidecars.json"),
        format!(
            r#"{{"sidecars":[{{"name":"ffmpeg","file_name":"ffmpeg.bin","url":"https://updates.habiff.si/cast/ffmpeg.zip","sha256":"{digest}"}}]}}"#
        ),
    )
    .unwrap();

    let (_root, mut config, _ws) = windows_rig();
    config.sidecar_dir = sidecars.clone();

    let report = PreflightDoctor::new(config.clone()).run_all();
    let check = report.get("sidecar_checksums").unwrap();
    assert_eq!(check.status, CheckStatus::Pass, "detail: {}", check.detail);
    assert!(check.detail.contains("Verified SHA-256"));

    // Tampered binary -> blocking failure.
    std::fs::write(sidecars.join("ffmpeg.bin"), b"tampered").unwrap();
    let report = PreflightDoctor::new(config.clone()).run_all();
    let check = report.get("sidecar_checksums").unwrap();
    assert_eq!(check.status, CheckStatus::Fail);
    assert!(check.detail.contains("checksum mismatch"), "detail: {}", check.detail);
    assert!(!report.passed());

    // Missing binary -> blocking failure.
    std::fs::remove_file(sidecars.join("ffmpeg.bin")).unwrap();
    let report = PreflightDoctor::new(config.clone()).run_all();
    let check = report.get("sidecar_checksums").unwrap();
    assert_eq!(check.status, CheckStatus::Fail);
    assert!(check.detail.contains("ffmpeg.bin missing"));

    // Broken manifest JSON -> blocking failure.
    std::fs::write(sidecars.join("sidecars.json"), b"{ not json").unwrap();
    let report = PreflightDoctor::new(config).run_all();
    assert_eq!(report.get("sidecar_checksums").unwrap().status, CheckStatus::Fail);
}

fn write_split_manifest(
    resource_dir: &Path,
    entries: &[(&str, &str, SidecarFileLocation)],
) -> PathBuf {
    let manifest = serde_json::json!({
        "sidecars": entries.iter().map(|(name, file_name, location)| {
            serde_json::json!({
                "name": name,
                "file_name": file_name,
                "url": "https://example.invalid/sidecars.zip",
                "sha256": "ab".repeat(32),
                "location": location,
            })
        }).collect::<Vec<_>>()
    });
    let path = resource_dir.join("sidecars.json");
    std::fs::create_dir_all(resource_dir).unwrap();
    std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    path
}

#[test]
fn installed_layout_requires_manifest_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let (_root, mut config, _ws) = windows_rig();
    config = config.with_installed_layout(dir.path().join("bin"), dir.path().join("resources"));

    let report = PreflightDoctor::new(config).run_all();
    let check = report.get("sidecar_checksums").unwrap();
    assert_eq!(check.status, CheckStatus::Fail);
    assert!(check.auto_fixable);
    assert!(!report.passed());
}

#[test]
fn installed_layout_verifies_split_executable_and_resource_roots() {
    let dir = tempfile::tempdir().unwrap();
    let executable_dir = dir.path().join("bin");
    let resource_dir = dir.path().join("resources");
    std::fs::create_dir_all(&executable_dir).unwrap();
    std::fs::create_dir_all(resource_dir.join("sidecars")).unwrap();
    std::fs::write(executable_dir.join("mediamtx.exe"), b"mediamtx").unwrap();
    std::fs::write(
        resource_dir.join("sidecars/avutil-61.dll"),
        b"avutil",
    )
    .unwrap();
    let manifest_path = write_split_manifest(
        &resource_dir,
        &[
            ("mediamtx", "mediamtx.exe", SidecarFileLocation::Executable),
            (
                "ffmpeg/avutil-61.dll",
                "sidecars/avutil-61.dll",
                SidecarFileLocation::Resource,
            ),
        ],
    );

    let (_root, mut config, _ws) = windows_rig();
    config = config.with_installed_layout(executable_dir, resource_dir.clone());
    config.sidecar_manifest_path = Some(manifest_path);
    let report = PreflightDoctor::new(config.clone()).run_all();
    let check = report.get("sidecar_checksums").unwrap();
    // The placeholder hashes are intentionally wrong; this proves both roots
    // are read and reported together rather than only the legacy sidecar_dir.
    assert_eq!(check.status, CheckStatus::Fail, "detail: {}", check.detail);
    assert!(check.detail.contains("mediamtx.exe checksum mismatch"));
    assert!(check.detail.contains("sidecars/avutil-61.dll checksum mismatch"));

    // A manifest-only install is valid when its entries hash to the files.
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(resource_dir.join("sidecars.json")).unwrap()).unwrap();
    let entries = manifest["sidecars"].as_array_mut().unwrap();
    for entry in entries {
        let path = match entry["location"].as_str() {
            Some("executable") => config
                .sidecar_executable_dir
                .as_ref()
                .unwrap()
                .join(entry["file_name"].as_str().unwrap()),
            _ => config
                .sidecar_resource_dir
                .as_ref()
                .unwrap()
                .join(entry["file_name"].as_str().unwrap()),
        };
        entry["sha256"] = serde_json::Value::String(
            cast_bootstrap::sha256_file(&path).unwrap(),
        );
    }
    let manifest_path = config.sidecar_manifest_path.clone().unwrap();
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let report = PreflightDoctor::new(config).run_all();
    assert_eq!(
        report.get("sidecar_checksums").unwrap().status,
        CheckStatus::Pass
    );
}

#[test]
fn bundled_ffmpeg_is_used_for_encoder_probe() {
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = dir.path().join("bin/ffmpeg.exe");
    std::fs::create_dir_all(ffmpeg.parent().unwrap()).unwrap();
    std::fs::write(&ffmpeg, b"fake ffmpeg").unwrap();

    let (_root, mut config, _ws) = windows_rig();
    config.ffmpeg_encoders_output = None;
    config.ffmpeg_library_dir = Some(dir.path().join("resources/sidecars"));
    config = config.with_bundled_ffmpeg(&ffmpeg);
    assert_eq!(config.ffmpeg_path, ffmpeg.to_string_lossy().as_ref());
    assert_eq!(
        config.ffmpeg_library_dir,
        Some(dir.path().join("resources/sidecars"))
    );
}

#[test]
fn bundled_ffmpeg_encoder_probe_uses_configured_library_path() {
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = dir.path().join("bin/ffmpeg.exe");
    let libraries = dir.path().join("resources/sidecars");
    std::fs::create_dir_all(ffmpeg.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&libraries).unwrap();
    std::fs::write(&ffmpeg, b"fake ffmpeg").unwrap();
    std::fs::write(libraries.join("avutil-61.dll"), b"dll").unwrap();

    let (_root, mut config, _ws) = windows_rig();
    config.ffmpeg_encoders_output = None;
    config.ffmpeg_library_dir = Some(libraries.clone());
    config = config.with_bundled_ffmpeg(&ffmpeg);
    assert_eq!(config.ffmpeg_path, ffmpeg.to_string_lossy().as_ref());
    assert_eq!(config.ffmpeg_library_dir, Some(libraries));
    let env = cast_bootstrap::ffmpeg_library_env(config.ffmpeg_library_dir.as_ref().unwrap());
    assert_eq!(env.len(), 1);
    assert!(std::env::split_paths(&env[0].1)
        .any(|path| path == config.ffmpeg_library_dir.clone().unwrap()));
}

#[test]
fn port_checks_detect_busy_ports() {
    // Occupy one TCP and one UDP port.
    let busy_tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    let busy_tcp_port = busy_tcp.local_addr().unwrap().port();
    let busy_udp_port = busy_udp.local_addr().unwrap().port();

    let (_root, mut config, _ws) = windows_rig();
    config.overlay_port = busy_tcp_port;
    config.webrtc_port = free_tcp_port();
    config.srt_port = busy_udp_port;

    let report = PreflightDoctor::new(config).run_all();
    let overlay = report.get("overlay_port").unwrap();
    assert_eq!(overlay.status, CheckStatus::Warn);
    assert!(overlay.detail.contains(&busy_tcp_port.to_string()));
    let srt = report.get("srt_port").unwrap();
    assert_eq!(srt.status, CheckStatus::Warn);
    assert!(srt.detail.contains(&busy_udp_port.to_string()));
    assert_eq!(report.get("webrtc_port").unwrap().status, CheckStatus::Pass);
}

#[test]
fn version_helpers() {
    assert_eq!(parse_obs_version("OBS Studio 29.1.2 (64-bit)"), Some((29, 1, 2)));
    assert_eq!(parse_obs_version("OBS 30.0"), Some((30, 0, 0)));
    assert_eq!(parse_obs_version("30"), Some((30, 0, 0)));
    assert_eq!(parse_obs_version("no version here"), None);
    assert_eq!(parse_obs_version(""), None);

    assert!(version_at_least("29.1.2", (28, 0, 0)));
    assert!(version_at_least("28", (28, 0, 0)));
    assert!(version_at_least("OBS 28.0.1", (28, 0, 0)));
    assert!(!version_at_least("27.2.4", (28, 0, 0)));
    assert!(!version_at_least("28.0", (28, 0, 1)));
    assert!(!version_at_least("garbage", (28, 0, 0)));
}
