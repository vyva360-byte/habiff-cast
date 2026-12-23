use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

use cast_bootstrap::{
    process_alive, render_mediamtx_config, restart_backoff, sha256_hex, verify_sha256_file,
    BlackFrameDetector, SidecarConfig, SidecarError, SidecarSpec, SidecarSupervisor,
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
