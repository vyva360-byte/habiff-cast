use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

#[cfg(windows)]
use cast_bootstrap::child_pids;
use cast_bootstrap::{
    ffmpeg_library_env, find_sidecar_manifest, load_sidecar_manifest,
    load_sidecar_manifest_file, prepend_path_env, process_alive, render_mediamtx_config,
    resolve_sidecar_entry_path, restart_backoff, sha256_hex, verify_sha256_file,
    write_mediamtx_config, BlackFrameDetector, SidecarConfig, SidecarError, SidecarFileLocation,
    SidecarManifest, SidecarSpec, SidecarSupervisor,
};

fn sleeper_args() -> Vec<String> {
    #[cfg(unix)]
    {
        vec!["-c".into(), "exec sleep 30".into()]
    }
    #[cfg(windows)]
    {
        vec!["/C".into(), "ping -t 127.0.0.1 > NUL".into()]
    }
}

fn shell_program() -> String {
    #[cfg(unix)]
    {
        "sh".to_string()
    }
    #[cfg(windows)]
    {
        "cmd".to_string()
    }
}

fn shell_path() -> String {
    #[cfg(unix)]
    {
        "/bin/sh".to_string()
    }
    #[cfg(windows)]
    {
        "C:\\Windows\\System32\\cmd.exe".to_string()
    }
}

fn sleeper_spec(name: &str) -> SidecarSpec {
    SidecarSpec::new(name, shell_program(), sleeper_args())
}

fn exiter_spec(name: &str) -> SidecarSpec {
    #[cfg(unix)]
    {
        SidecarSpec::new(name, "sh", vec!["-c".into(), "exit 1".into()])
    }
    #[cfg(windows)]
    {
        SidecarSpec::new(name, "cmd", vec!["/C".into(), "exit 1".into()])
    }
}

#[tokio::test]
async fn sidecar_supervisor_leaves_zero_orphans() {
    let mut supervisor = SidecarSupervisor::new();
    supervisor.add(sleeper_spec("mediamtx"));

    let pids = supervisor.start_all().await.unwrap();
    assert_eq!(pids.len(), 1);
    let pid = pids[0];
    assert!(supervisor.is_running("mediamtx"));
    assert!(process_alive(pid), "sidecar should be alive after start");

    // On Windows the shell must not leave its ping child behind. All child
    // observations stay inside the cfg block so non-Windows tests compile
    // without unused imports or variables.
    #[cfg(windows)]
    let mut children: Vec<u32> = Vec::new();
    #[cfg(windows)]
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            children = child_pids(pid);
            if !children.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !children.is_empty(),
            "test shell should have spawned an observable child"
        );
    }

    let health = supervisor.health_check_all().await;
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].name, "mediamtx");
    assert!(health[0].running);
    assert!(health[0].healthy);
    assert_eq!(health[0].pid, Some(pid));

    supervisor.shutdown_all().await;
    assert!(supervisor.running_pids().is_empty());
    assert!(!supervisor.is_running("mediamtx"));
    // Wait briefly for the OS to reap the process, then verify it is gone.
    let deadline = Instant::now() + Duration::from_secs(2);
    while process_alive(pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!process_alive(pid), "sidecar pid {pid} must not survive shutdown");

    #[cfg(windows)]
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && children.iter().any(|child| process_alive(*child)) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        for child in children {
            assert!(
                !process_alive(child),
                "child pid {child} must not survive parent shutdown"
            );
        }
    }
}

#[tokio::test]
async fn sidecar_health_check_uses_tcp_port() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let mut supervisor = SidecarSupervisor::new();
    supervisor.add(sleeper_spec("mediamtx").with_health_port(port));
    supervisor.start_all().await.unwrap();

    let health = supervisor.health_check_all().await;
    assert!(health[0].running);
    assert!(health[0].healthy, "health port {port} accepts connections");

    drop(listener);
    // Closing the listener does not guarantee the port refuses a connect on
    // the very next instruction (TIME_WAIT / scheduler timing). Poll until
    // the kernel actually stops accepting connections, then assert.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let health = supervisor.health_check_all().await;
        if !health[0].healthy {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let health = supervisor.health_check_all().await;
    assert!(health[0].running, "process is still running");
    assert!(!health[0].healthy, "health port is closed");

    supervisor.shutdown_all().await;
    assert!(supervisor.running_pids().is_empty());
}

#[tokio::test]
async fn sidecar_checksum_verification_blocks_tampered_binaries() {
    let program = shell_path();
    let expected = sha256_hex(&std::fs::read(&program).unwrap());

    // Correct checksum -> starts.
    let mut good = SidecarSupervisor::new();
    good.add(SidecarSpec::new("shell", &program, sleeper_args()).with_checksum(expected.clone()));
    let pid = good.start("shell").await.unwrap();
    assert!(process_alive(pid));
    good.shutdown_all().await;

    // Wrong checksum -> refused, nothing started.
    let mut bad = SidecarSupervisor::new();
    bad.add(
        SidecarSpec::new("shell", &program, sleeper_args())
            .with_checksum("00".repeat(32)),
    );
    let err = bad.start("shell").await.unwrap_err();
    match err {
        SidecarError::ChecksumMismatch { name, expected, actual } => {
            assert_eq!(name, "shell");
            assert_eq!(expected, "00".repeat(32));
            assert_eq!(actual, expected_hex_lower(&program));
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(bad.running_pids().is_empty());

    // Missing file with checksum set -> refused.
    let mut missing = SidecarSupervisor::new();
    missing.add(
        SidecarSpec::new("ghost", "/nonexistent/habiff-cast-sidecar", vec![])
            .with_checksum(expected),
    );
    assert!(matches!(
        missing.start("ghost").await,
        Err(SidecarError::ChecksumMismatch { .. })
    ));
}

fn expected_hex_lower(program: &str) -> String {
    sha256_hex(&std::fs::read(program).unwrap())
}

#[tokio::test]
async fn supervisor_detects_exited_child_and_restarts_with_backoff() {
    let mut supervisor = SidecarSupervisor::new();
    supervisor.add(exiter_spec("flaky"));
    supervisor.start_all().await.unwrap();

    tokio::time::sleep(Duration::from_millis(200)).await;
    let health = supervisor.health_check_all().await;
    assert_eq!(health.len(), 1);
    assert!(!health[0].running, "child exited immediately");
    assert!(!health[0].healthy);
    assert_eq!(health[0].pid, None);
    assert_eq!(health[0].restarts, 0);
    assert!(supervisor.running_pids().is_empty());

    let started = Instant::now();
    let restarted = supervisor.restart_failed().await.unwrap();
    let elapsed = started.elapsed();
    assert_eq!(restarted, vec!["flaky".to_string()]);
    assert!(
        elapsed >= Duration::from_millis(230),
        "first restart must wait the 250ms backoff, took {elapsed:?}"
    );
    assert!(elapsed < Duration::from_secs(3));

    let health = supervisor.health_check_all().await;
    assert_eq!(health[0].restarts, 1);
    supervisor.shutdown_all().await;
}

#[tokio::test]
async fn restart_failed_skips_healthy_and_never_started_sidecars() {
    let mut supervisor = SidecarSupervisor::new();
    supervisor.add(sleeper_spec("healthy"));
    supervisor.add(sleeper_spec("never_started"));
    supervisor.start("healthy").await.unwrap();

    let restarted = supervisor.restart_failed().await.unwrap();
    assert!(restarted.is_empty());
    assert!(!supervisor.is_running("never_started"));
    assert!(supervisor.is_running("healthy"));

    supervisor.shutdown_all().await;
}

#[tokio::test]
async fn unknown_sidecar_start_is_not_found() {
    let mut supervisor = SidecarSupervisor::new();
    match supervisor.start("does-not-exist").await {
        Err(SidecarError::NotFound(name)) => assert_eq!(name, "does-not-exist"),
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn restart_backoff_is_capped() {
    assert_eq!(restart_backoff(0), Duration::from_millis(250));
    assert_eq!(restart_backoff(1), Duration::from_millis(500));
    assert_eq!(restart_backoff(2), Duration::from_millis(1000));
    assert_eq!(restart_backoff(3), Duration::from_millis(2000));
    assert_eq!(restart_backoff(4), Duration::from_millis(4000));
    assert_eq!(restart_backoff(5), Duration::from_millis(8000));
    assert_eq!(restart_backoff(6), Duration::from_millis(8000));
    assert_eq!(restart_backoff(100), Duration::from_millis(8000));
}

#[test]
fn black_frame_detector_flags_sustained_black() {
    let mut detector = BlackFrameDetector::new(16, 2000);
    assert!(!detector.observe(5, 0));
    assert!(!detector.observe(5, 1000));
    assert!(!detector.observe(5, 1999));
    assert!(detector.observe(5, 2000));
    assert!(detector.observe(8, 2500));

    // A bright frame resets the timer.
    assert!(!detector.observe(120, 2600));
    assert!(!detector.observe(5, 2700));
    assert!(!detector.observe(5, 4600));
    assert!(detector.observe(5, 4700));

    detector.reset();
    assert!(!detector.observe(5, 5000));
    assert!(detector.observe(5, 7000));
}

#[test]
fn mediamtx_config_renders_all_observer_paths() {
    let config = SidecarConfig::default();
    let yaml = render_mediamtx_config(&config);

    assert!(yaml.contains("srt: yes"));
    assert!(yaml.contains("srtAddress: :8890"));
    assert!(yaml.contains("webrtc: yes"));
    assert!(yaml.contains("webrtcAddress: :8889"));
    assert!(yaml.contains("api: yes"));
    assert!(yaml.contains("apiAddress: 127.0.0.1:9997"));
    for index in 1..=16 {
        assert!(
            yaml.contains(&format!("  observer-{index:02}:\n    source: publisher")),
            "missing observer-{index:02}"
        );
    }
    assert!(!yaml.contains("observer-17"));
    assert!(yaml.contains("all_others:"));

    let small = render_mediamtx_config(&SidecarConfig {
        srt_port: 9000,
        webrtc_port: 9001,
        observers: 4,
        api: false,
    });
    assert!(small.contains("srtAddress: :9000"));
    assert!(small.contains("webrtcAddress: :9001"));
    assert!(small.contains("api: no"));
    assert!(!small.contains("apiAddress"));
    assert!(small.contains("observer-04:"));
    assert!(!small.contains("observer-05:"));
}

#[test]
fn sha256_helpers() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sidecar.bin");
    std::fs::write(&path, b"abc").unwrap();
    assert!(verify_sha256_file(&path, "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD").unwrap());
    assert!(!verify_sha256_file(&path, &"0".repeat(64)).unwrap());
    assert!(verify_sha256_file(Path::new("/nonexistent/habiff-cast-file"), "abc").is_err());
}

#[test]
fn sidecar_spec_builders() {
    let spec = SidecarSpec::new("ffmpeg", "ffmpeg.exe", vec!["-version".into()])
        .with_health_port(4456)
        .with_checksum("abc")
        .with_env("CAST_SIDECAR", "1");
    assert_eq!(spec.name, "ffmpeg");
    assert_eq!(spec.health_tcp_port, Some(4456));
    assert_eq!(spec.checksum_sha256.as_deref(), Some("abc"));
    assert_eq!(spec.env, vec![("CAST_SIDECAR".to_string(), "1".to_string())]);
}

fn manifest_entry(
    name: &str,
    file_name: &str,
    location: SidecarFileLocation,
) -> SidecarManifest {
    SidecarManifest {
        name: name.to_string(),
        file_name: file_name.to_string(),
        url: "https://example.invalid/sidecar.zip".to_string(),
        sha256: "ab".repeat(32),
        location,
    }
}

#[test]
fn split_manifest_resolves_executable_and_resource_roots() {
    let dir = tempfile::tempdir().unwrap();
    let executable_dir = dir.path().join("bin");
    let resource_dir = dir.path().join("resources");
    std::fs::create_dir_all(&executable_dir).unwrap();
    std::fs::create_dir_all(resource_dir.join("sidecars")).unwrap();
    let manifest_path = resource_dir.join("sidecars.json");
    std::fs::write(
        &manifest_path,
        r#"{"sidecars":[
            {"name":"ffmpeg","file_name":"ffmpeg.exe","url":"https://example.invalid/ffmpeg.zip","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","location":"executable"},
            {"name":"ffmpeg/avutil-61.dll","file_name":"sidecars/avutil-61.dll","url":"https://example.invalid/ffmpeg.zip","sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","location":"resource"}
        ]}"#,
    )
    .unwrap();

    let entries = load_sidecar_manifest_file(&manifest_path).unwrap();
    assert_eq!(
        resolve_sidecar_entry_path(&entries[0], &executable_dir, &resource_dir, &manifest_path)
            .unwrap(),
        executable_dir.join("ffmpeg.exe")
    );
    assert_eq!(
        resolve_sidecar_entry_path(&entries[1], &executable_dir, &resource_dir, &manifest_path)
            .unwrap(),
        resource_dir.join("sidecars/avutil-61.dll")
    );
    assert_eq!(
        find_sidecar_manifest(&executable_dir, &resource_dir),
        Some(manifest_path)
    );
}

#[test]
fn split_manifest_rejects_unsafe_and_absolute_file_names() {
    let dir = tempfile::tempdir().unwrap();
    let manifest_path = dir.path().join("sidecars.json");
    for file_name in [
        "../escape.dll",
        "C:/escape.dll",
        "/absolute.dll",
        "sidecars\\..\\escape.dll",
    ] {
        let json_file_name = file_name.replace('\\', "\\\\");
        std::fs::write(
            &manifest_path,
            format!(
                r#"{{"sidecars":[{{"name":"bad","file_name":"{json_file_name}","url":"https://example.invalid/x.zip","sha256":"{}","location":"resource"}}]}}"#,
                "ab".repeat(32)
            ),
        )
        .unwrap();
        let error = load_sidecar_manifest_file(&manifest_path).unwrap_err();
        assert!(
            error.contains("invalid manifest entry"),
            "{file_name} produced {error}"
        );
    }
}

#[test]
fn legacy_manifest_defaults_to_manifest_directory() {
    let dir = tempfile::tempdir().unwrap();
    let manifest_path = dir.path().join("sidecars.json");
    std::fs::write(
        &manifest_path,
        format!(
            r#"{{"sidecars":[{{"name":"ffmpeg","file_name":"ffmpeg.bin","url":"https://example.invalid/x.zip","sha256":"{}"}}]}}"#,
            "ab".repeat(32)
        ),
    )
    .unwrap();
    let entries = load_sidecar_manifest(&dir.path()).unwrap();
    assert_eq!(entries[0].location, SidecarFileLocation::Auto);
    assert_eq!(
        resolve_sidecar_entry_path(&entries[0], Path::new("unused"), Path::new("unused"), &manifest_path)
            .unwrap(),
        dir.path().join("ffmpeg.bin")
    );
}

#[test]
fn mediamtx_config_is_written_under_writable_directory() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("app-data/sidecars");
    let path = write_mediamtx_config(&target, &SidecarConfig::default()).unwrap();
    assert_eq!(path, target.join("mediamtx.yml"));
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("srtAddress: :8890"));
    assert!(text.contains("webrtcAddress: :8889"));
}

#[test]
fn ffmpeg_environment_prepends_resource_directory() {
    let dir = tempfile::tempdir().unwrap();
    let resource = dir.path().join("resources/sidecars");
    std::fs::create_dir_all(&resource).unwrap();
    let existing = std::env::join_paths([dir.path().join("bin")]).unwrap();
    let existing = existing.to_string_lossy().into_owned();
    let value = prepend_path_env(&resource, Some(&existing));
    let parts: Vec<_> = std::env::split_paths(&value).collect();
    assert_eq!(parts.first(), Some(&resource));
    assert!(parts.iter().any(|path| path == &dir.path().join("bin")));

    let env = ffmpeg_library_env(&resource);
    assert_eq!(env.len(), 1);
    let (key, value) = &env[0];
    if cfg!(windows) {
        assert_eq!(key, "PATH");
    } else {
        assert_eq!(key, "LD_LIBRARY_PATH");
    }
    assert!(std::env::split_paths(value)
        .any(|path| path == resource));
}

#[test]
fn manifest_entry_helpers_keep_explicit_locations() {
    let entry = manifest_entry("ffmpeg", "ffmpeg.exe", SidecarFileLocation::Executable);
    assert_eq!(entry.location, SidecarFileLocation::Executable);
    assert_eq!(entry.file_name, "ffmpeg.exe");
}
