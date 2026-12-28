//! Opt-in live OBS Studio acceptance tests (real OBS WebSocket v5).
//!
//! Run only when a disposable OBS instance is reachable:
//!   HABIFF_CAST_LIVE_OBS=1 cargo test -p habiff-cast-desktop --test live_obs_tests -- --nocapture
//!
//! Prerequisites in the disposable OBS scene collection (see
//! `docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md` for the operator rig):
//! - OBS WebSocket v5 enabled on `HABIFF_CAST_OBS_HOST`:`HABIFF_CAST_OBS_PORT`
//!   (default `127.0.0.1:4455`, optional `HABIFF_CAST_OBS_PASSWORD`).
//! - Scenes `STANDBY / INTERMISSION`, `Director - Match 1`, `Director - Match 2`,
//!   `Director - Match 3`.
//! - Media source `Observer SRT 01`.
//! - Global audio inputs `Host Mic 1`, `Host Mic 2`, `Soundboard Bus` that are
//!   not bound to a volatile scene.
//! - Transition `Habiff Stinger` (450 ms stinger). `Desktop Capture` and
//!   `Game Capture` are created by this test when missing.
//!
//! The test drives the SAME command functions as the Tauri shell / touch desk /
//! hardware bridge (`take_stinger`, `panic_standby`, `tag_replay`,
//! `apply_touch`, `dispatch_hardware_action`) through a live `CastObsBridge`,
//! then reads OBS state back over an independent WebSocket connection to prove
//! the UI snapshot and OBS agree. Without `HABIFF_CAST_LIVE_OBS=1` the test is
//! a no-op so normal workspace runs stay headless.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cast_hardware::HardwareAction;
use cast_obs::{
    ObsConfig, ObsController, ObsError, ObsTransport, ObwsTransport, TakeMacroRequest, TakeTrigger,
};
use cast_server::TouchCommand;
use habiff_cast_desktop_lib::{
    apply_touch, dispatch_hardware_action, get_snapshot, load_preview, obs_config_from_env,
    obs_scene_for, obs_take_request, panic_standby, tag_replay, take_stinger, AppState,
    CastObsBridge, ObsDirector, OBS_BRIDGE_TIMEOUT,
};
use obws::requests::inputs::{Create, InputId};
use obws::requests::scenes::SceneId;
use serde_json::json;

fn live_enabled() -> bool {
    std::env::var("HABIFF_CAST_LIVE_OBS").as_deref() == Ok("1")
}

/// The tests in this binary drive one shared disposable OBS instance, so they
/// must never run concurrently with each other.
static LIVE_OBS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

async fn raw_client(config: &ObsConfig) -> obws::Client {
    use obws::client::{
        ConnectConfig, DangerousConnectConfig, DEFAULT_BROADCAST_CAPACITY, DEFAULT_CONNECT_TIMEOUT,
    };
    // Same version-gate bypass as `ObwsTransport` so the independent readback
    // client also works on older disposable OBS rigs (verified on 32.2.0 /
    // obs-websocket 5.7.4 and 30.0.2 / 5.3.4).
    let connect = ConnectConfig {
        host: config.host.as_str(),
        port: config.port,
        password: config.password.as_deref(),
        dangerous: Some(DangerousConnectConfig {
            skip_studio_version_check: true,
            skip_websocket_version_check: true,
        }),
        event_subscriptions: Some(obws::requests::EventSubscription::NONE),
        broadcast_capacity: DEFAULT_BROADCAST_CAPACITY,
        connect_timeout: DEFAULT_CONNECT_TIMEOUT,
    };
    obws::Client::connect_with_config(connect)
        .await
        .expect("connect to live OBS WebSocket v5")
}

async fn program(config: &ObsConfig) -> String {
    let data = cast_obs::transport::raw_obs_request(
        &config.host,
        config.port,
        config.password.as_deref(),
        "GetCurrentProgramScene",
        None,
    )
    .await
    .expect("read OBS program scene");
    data["currentProgramSceneName"]
        .as_str()
        .expect("currentProgramSceneName")
        .to_string()
}

async fn preview(config: &ObsConfig) -> String {
    let data = cast_obs::transport::raw_obs_request(
        &config.host,
        config.port,
        config.password.as_deref(),
        "GetCurrentPreviewScene",
        None,
    )
    .await
    .expect("read OBS preview scene");
    data["currentPreviewSceneName"]
        .as_str()
        .expect("currentPreviewSceneName")
        .to_string()
}

async fn input_names(config: &ObsConfig) -> Vec<String> {
    // Read the input list through the product transport so the compatibility
    // fallback for OBS 28-30.x (missing inputUuid) is exercised here too.
    let mut transport =
        ObwsTransport::new(config.host.clone(), config.port, config.password.clone());
    transport
        .connect()
        .await
        .expect("connect transport to list OBS inputs");
    let names = transport.list_inputs().await.expect("list OBS inputs");
    let _ = transport.disconnect().await;
    names
}

async fn observer_input(raw: &obws::Client) -> String {
    let settings = raw
        .inputs()
        .settings::<serde_json::Value>(InputId::Name("Observer SRT 01"))
        .await
        .expect("read Observer SRT 01 settings")
        .settings;
    settings["input"].as_str().unwrap_or_default().to_string()
}

async fn muted(raw: &obws::Client, input: &str) -> bool {
    raw.inputs()
        .muted(InputId::Name(input))
        .await
        .unwrap_or_else(|error| panic!("read mute state of `{input}`: {error}"))
}

/// Wait until OBS reports `expected` as Program. Returns (reached, elapsed ms).
async fn wait_program(config: &ObsConfig, expected: &str, timeout: Duration) -> (bool, u128) {
    let started = Instant::now();
    loop {
        if program(config).await == expected {
            return (true, started.elapsed().as_millis());
        }
        if started.elapsed() > timeout {
            return (false, started.elapsed().as_millis());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait until OBS finishes the studio transition and swaps Preview to
/// `expected` (the previous Program scene). Returns (reached, elapsed ms).
async fn wait_preview(config: &ObsConfig, expected: &str, timeout: Duration) -> (bool, u128) {
    let started = Instant::now();
    loop {
        if preview(config).await == expected {
            return (true, started.elapsed().as_millis());
        }
        if started.elapsed() > timeout {
            return (false, started.elapsed().as_millis());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn current_transition(config: &ObsConfig) -> String {
    // Raw readback so the test also works on OBS 30.x, whose
    // GetCurrentSceneTransition response has no transitionUuid.
    let data = cast_obs::transport::raw_obs_request(
        &config.host,
        config.port,
        config.password.as_deref(),
        "GetCurrentSceneTransition",
        None,
    )
    .await
    .expect("GetCurrentSceneTransition");
    data["transitionName"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

async fn ensure_volatile_inputs(raw: &obws::Client, config: &ObsConfig) {
    // Volatile capture sources must support audio because PANIC mutes and
    // restores their audio state. A media source (`ffmpeg_source`) fed by a
    // short local file is audio-capable on every OBS version; plain colour
    // sources reject SetInputMute on OBS 32+.
    let media = std::env::var("HABIFF_CAST_LIVE_OBS_MEDIA")
        .unwrap_or_else(|_| "/tmp/obs-lab/volatile.mp4".to_string());
    assert!(
        std::path::Path::new(&media).is_file(),
        "live OBS volatile media `{media}` is missing; set HABIFF_CAST_LIVE_OBS_MEDIA to a short local media file with audio"
    );
    let existing = input_names(config).await;
    for name in ["Desktop Capture", "Game Capture"] {
        let mut needs_create = !existing.iter().any(|n| n == name);
        if !needs_create {
            // Reuse an audio-capable source; a plain colour source from an
            // older rig rejects SetInputMute on OBS 32+, so rename it out of
            // the way and create a media source with the configured name.
            match raw.inputs().set_muted(InputId::Name(name), false).await {
                Ok(()) => {}
                Err(obws::error::Error::Api { .. }) => {
                    let legacy = format!("{name} legacy {}", std::process::id());
                    raw.inputs()
                        .set_name(InputId::Name(name), &legacy)
                        .await
                        .unwrap_or_else(|error| {
                            panic!("move aside non-audio volatile source `{name}`: {error}")
                        });
                    needs_create = true;
                }
                Err(error) => panic!("probe mute state of `{name}`: {error}"),
            }
        }
        if needs_create {
            raw.inputs()
                .create(Create {
                    scene: SceneId::Name("Director - Match 1"),
                    input: name,
                    kind: "ffmpeg_source",
                    settings: Some(json!({
                        "local_file": media,
                        "looping": true,
                        "restart_on_activate": true
                    })),
                    enabled: Some(true),
                })
                .await
                .unwrap_or_else(|error| panic!("create volatile source `{name}`: {error}"));
        }
        raw.inputs()
            .set_muted(InputId::Name(name), false)
            .await
            .expect("unmute volatile source");
    }
}

async fn reset_obs(raw: &obws::Client) {
    raw.ui()
        .set_studio_mode_enabled(true)
        .await
        .expect("enable Studio Mode");
    raw.scenes()
        .set_current_program_scene("Director - Match 1")
        .await
        .expect("reset program scene");
    raw.scenes()
        .set_current_preview_scene("STANDBY / INTERMISSION")
        .await
        .expect("reset preview scene");
    for input in [
        "Host Mic 1",
        "Host Mic 2",
        "Soundboard Bus",
        "Desktop Capture",
        "Game Capture",
    ] {
        raw.inputs()
            .set_muted(InputId::Name(input), false)
            .await
            .expect("unmute input");
    }
}

async fn ensure_replay_buffer(raw: &obws::Client) {
    if !raw.replay_buffer().status().await.expect("replay status") {
        raw.replay_buffer().start().await.expect("start replay buffer");
        // Give OBS time to capture at least one frame.
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
}

#[test]
fn live_obs_director_take_panic_replay_roundtrip() {
    if !live_enabled() {
        eprintln!("SKIP live_obs_director_take_panic_replay_roundtrip: set HABIFF_CAST_LIVE_OBS=1 with a disposable OBS instance");
        return;
    }
    let _serial = LIVE_OBS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    let config = obs_config_from_env();
    let host = config.host.clone();
    let port = config.port;
    let password = config.password.clone();
    let raw = runtime.block_on(raw_client(&config));

    // Setup + read-only baseline.
    runtime.block_on(async {
        ensure_volatile_inputs(&raw, &config).await;
        reset_obs(&raw).await;
        ensure_replay_buffer(&raw).await;
        let transition = current_transition(&config).await;
        assert_eq!(
            transition, "Habiff Stinger",
            "test OBS must have the 450 ms stinger configured; got {transition:?}"
        );
    });

    let controller = ObsController::new(
        ObwsTransport::new(host, port, password),
        config.clone(),
    );
    let bridge = CastObsBridge::spawn(controller, OBS_BRIDGE_TIMEOUT);
    let state = AppState::new_with_obs(None, None, Arc::new(bridge))
        .expect("AppState with live OBS bridge");
    assert_eq!(get_snapshot(&state).unwrap().program_match_id, "m1");
    assert_eq!(get_snapshot(&state).unwrap().preview_match_id, "m2");

    // ---- TAKE 1: Director UI path (m2, explicit SRT port) ----
    let started = Instant::now();
    let snap = take_stinger(&state).expect("live TAKE m2");
    let take_rpc_ms = started.elapsed().as_millis();
    assert_eq!(snap.program_match_id, "m2");
    assert_eq!(snap.preview_match_id, "m1");
    assert!(snap.obs.enabled && snap.obs.connected, "obs={:?}", snap.obs);
    assert!(snap.obs.last_error.is_none(), "obs={:?}", snap.obs);
    let event = snap.events.first().expect("take event");
    assert_eq!(event.payload["obs"]["applied"], true);
    assert_eq!(event.payload["obs"]["stinger_fired"], true);
    assert_eq!(event.payload["obs"]["steps"][0], "set_transition:Habiff Stinger@450ms");
    assert_eq!(event.payload["obs"]["steps"][1], "preview_scene:Director - Match 2");
    assert_eq!(event.payload["obs"]["steps"][2], "observer_source:Observer SRT 01=srt://observer-02:8890");
    assert_eq!(event.payload["obs"]["audio_cue"]["played"], true, "TAKE audio cue should fire on the soundboard bus: {}", event.payload["obs"]["audio_cue"]);
    assert_eq!(state.hub().snapshot_now().program_match_id.as_deref(), Some("m2"));

    let (reached, program_ms) = runtime.block_on(wait_program(&config, "Director - Match 2", Duration::from_secs(8)));
    assert!(reached, "OBS did not cut Program to Director - Match 2 (UI says m2)");
    let (swapped, preview_ms) =
        runtime.block_on(wait_preview(&config, "Director - Match 1", Duration::from_secs(8)));
    assert!(
        swapped,
        "OBS preview should swap to the old Program scene after the 450 ms stinger; program_ms={program_ms} preview_ms={preview_ms}"
    );
    println!("LIVE_OBS take1 rpc_ms={take_rpc_ms} program_ms={program_ms} stinger_preview_swap_ms={preview_ms} (450 ms stinger)");
    runtime.block_on(async {
        assert_eq!(program(&config).await, "Director - Match 2");
        assert_eq!(preview(&config).await, "Director - Match 1", "OBS preview should swap to the old Program scene");
        assert_eq!(observer_input(&raw).await, "srt://observer-02:8890");
        assert_eq!(current_transition(&config).await, "Habiff Stinger");
    });

    // ---- TAKE 2: touch-director path (m3, bare SRT host -> port 8890) ----
    let preview_snap = load_preview(&state, "m3").expect("preview m3");
    assert_eq!(preview_snap.preview_match_id, "m3");
    let snap = apply_touch(&state, TouchCommand::Take).expect("touch TAKE m3");
    assert_eq!(snap.program_match_id, "m3");
    assert_eq!(snap.preview_match_id, "m2");
    let event = snap.events.first().expect("touch take event");
    assert_eq!(event.payload["obs"]["applied"], true);
    assert_eq!(event.payload["obs"]["steps"][2], "observer_source:Observer SRT 01=srt://observer-03:8890");
    assert_eq!(event.payload["obs"]["audio_cue"]["played"], true);
    assert_eq!(state.hub().snapshot_now().program_match_id.as_deref(), Some("m3"));
    let (reached, touch_program_ms) =
        runtime.block_on(wait_program(&config, "Director - Match 3", Duration::from_secs(8)));
    assert!(reached, "OBS did not cut Program to Director - Match 3 (UI says m3)");
    let (swapped, touch_preview_ms) =
        runtime.block_on(wait_preview(&config, "Director - Match 2", Duration::from_secs(8)));
    assert!(
        swapped,
        "OBS preview should swap to the old Program scene after the touch TAKE; program_ms={touch_program_ms} preview_ms={touch_preview_ms}"
    );
    println!("LIVE_OBS take2 (touch, missing port mapped) program_ms={touch_program_ms} stinger_preview_swap_ms={touch_preview_ms}");
    runtime.block_on(async {
        assert_eq!(program(&config).await, "Director - Match 3");
        assert_eq!(preview(&config).await, "Director - Match 2");
        assert_eq!(observer_input(&raw).await, "srt://observer-03:8890");
    });

    // ---- PANIC engage: hardware-command path (Stream Deck / MIDI / Companion) ----
    let started = Instant::now();
    let snap = dispatch_hardware_action(&state, &HardwareAction::PanicToggle)
        .expect("hardware PANIC engage");
    assert!(snap.panic_active, "UI panic must be engaged after OBS confirmed the cut");
    assert!(snap.obs.connected, "obs={:?}", snap.obs);
    assert!(snap.obs.last_error.is_none(), "obs={:?}", snap.obs);
    assert!(snap.obs.last_action.as_deref().unwrap_or_default().starts_with("panic_on -> STANDBY / INTERMISSION"));
    assert!(state.hub().snapshot_now().panic_active);
    let (reached, panic_ms) =
        runtime.block_on(wait_program(&config, "STANDBY / INTERMISSION", Duration::from_secs(3)));
    let panic_total_ms = started.elapsed().as_millis();
    assert!(reached, "OBS did not cut Program to the standby scene");
    println!("LIVE_OBS panic_engage command_ms={panic_total_ms} obs_program_ms={panic_ms} budget_ms=150");
    assert!(
        panic_total_ms < 150,
        "PANIC engage took {panic_total_ms} ms (OBS observed at {panic_ms} ms); blueprint budget is < 150 ms"
    );
    runtime.block_on(async {
        let names = input_names(&config).await;
        for global in ["Host Mic 1", "Host Mic 2", "Soundboard Bus"] {
            assert!(names.iter().any(|n| n == global), "global audio input `{global}` vanished");
            assert!(!muted(&raw, global).await, "global audio input `{global}` was muted by PANIC");
        }
        assert!(muted(&raw, "Desktop Capture").await, "volatile source Desktop Capture must be muted during PANIC");
        assert!(muted(&raw, "Game Capture").await, "volatile source Game Capture must be muted during PANIC");
    });
    let event = snap.events.first().expect("panic event");
    assert_eq!(event.payload["obs"]["applied"], true);
    assert_eq!(event.payload["obs"]["muted_sources"], json!(["Desktop Capture", "Game Capture"]));
    assert_eq!(event.payload["obs"]["global_bus_live"], true);

    // ---- PANIC clear: touch-director path ----
    let started = Instant::now();
    let snap = apply_touch(&state, TouchCommand::PanicToggle).expect("touch PANIC clear");
    assert!(!snap.panic_active, "UI panic must clear only after OBS confirmed the restore");
    assert!(snap.obs.connected, "obs={:?}", snap.obs);
    assert!(snap.obs.last_error.is_none(), "obs={:?}", snap.obs);
    assert!(snap.obs.last_action.as_deref().unwrap_or_default().starts_with("panic_off -> Director - Match 3"));
    assert_eq!(snap.program_match_id, "m3");
    assert!(!state.hub().snapshot_now().panic_active);
    let (reached, clear_obs_ms) =
        runtime.block_on(wait_program(&config, "Director - Match 3", Duration::from_secs(3)));
    let clear_total_ms = started.elapsed().as_millis();
    assert!(reached, "OBS did not restore Program to Director - Match 3");
    println!("LIVE_OBS panic_clear command_ms={clear_total_ms} obs_program_ms={clear_obs_ms}");
    runtime.block_on(async {
        for input in ["Desktop Capture", "Game Capture", "Host Mic 1", "Host Mic 2", "Soundboard Bus"] {
            assert!(!muted(&raw, input).await, "`{input}` must be unmuted after PANIC clear");
        }
    });

    // ---- Replay tag: OBS SaveReplayBuffer writes a real replay file ----
    let replays_before = get_snapshot(&state).unwrap().replays.len();
    let snap = tag_replay(&state, Some(15.0)).expect("tag replay");
    assert_eq!(snap.replays.len(), replays_before + 1, "local clip must be recorded");
    assert!(snap.obs.connected, "obs={:?}", snap.obs);
    assert!(
        snap.obs.last_action.as_deref().unwrap_or_default().starts_with("replay buffer saved"),
        "obs={:?}",
        snap.obs
    );
    let saved_path = runtime.block_on(async {
        // OBS 32+ writes the replay asynchronously and GetLastReplayBufferReplay
        // can be empty for a moment right after SaveReplayBuffer.
        let mut path = String::new();
        for _ in 0..100 {
            path = raw.replay_buffer().last_replay().await.unwrap_or_default();
            if !path.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!path.is_empty(), "GetLastReplayBufferReplay stayed empty after SaveReplayBuffer");
        let mut size = 0u64;
        for _ in 0..100 {
            if let Ok(meta) = std::fs::metadata(&path) {
                size = meta.len();
                if size > 0 {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        (path, size)
    });
    assert!(saved_path.1 > 0, "OBS reported replay `{}` but the file is missing or empty", saved_path.0);
    println!("LIVE_OBS replay_saved path={} bytes={}", saved_path.0, saved_path.1);
    assert!(std::path::Path::new(&saved_path.0).exists());

    // ---- Replay tag while the OBS replay buffer is stopped must fail soft ----
    runtime.block_on(async {
        raw.replay_buffer().stop().await.expect("stop replay buffer");
        // OBS 32 stops the replay buffer output asynchronously (it flushes the
        // pending write first); wait until OBS itself reports it inactive.
        let stopped = Instant::now();
        loop {
            if !raw.replay_buffer().status().await.expect("replay status after stop") {
                break;
            }
            assert!(
                stopped.elapsed() < Duration::from_secs(8),
                "OBS replay buffer did not report inactive within 8s after StopReplayBuffer"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    });
    let replays_before = get_snapshot(&state).unwrap().replays.len();
    let snap = tag_replay(&state, Some(5.0)).expect("replay tag stays fail-soft");
    assert_eq!(snap.replays.len(), replays_before + 1, "local clip must still be recorded");
    assert!(!snap.obs.connected, "inactive replay buffer must not report success: {:?}", snap.obs);
    assert!(
        snap.obs.last_error.as_deref().unwrap_or_default().contains("replay buffer is not active"),
        "expected inactive replay buffer error, got {:?}",
        snap.obs.last_error
    );
    assert!(
        snap.events.first().map(|e| e.description.contains("did not complete")).unwrap_or(false),
        "fail-soft OBS error must be logged"
    );
    runtime.block_on(async {
        raw.replay_buffer().start().await.expect("restart replay buffer");
        tokio::time::sleep(Duration::from_millis(500)).await;
    });

    // ---- Fail-closed precheck with a missing OBS scene: no OBS mutation ----
    let raw2 = runtime.block_on(raw_client(&config));
    let bridge2 = CastObsBridge::spawn(
        ObsController::new(ObwsTransport::new(config.host.clone(), config.port, config.password.clone()), config.clone()),
        OBS_BRIDGE_TIMEOUT,
    );
    runtime.block_on(async {
        let before_program = program(&config).await;
        let before_input = observer_input(&raw2).await;
        let err = bridge2
            .take(&obs_take_request("m99", "srt://observer-99"))
            .expect_err("missing scene must fail the take precheck");
        assert!(matches!(err, ObsError::PrecheckFailed(_)), "unexpected error: {err:?}");
        assert_eq!(program(&config).await, before_program, "precheck failure must not change Program");
        assert_eq!(observer_input(&raw2).await, before_input, "precheck failure must not touch the SRT source");

        let telemetry = TakeMacroRequest {
            trigger: TakeTrigger::Telemetry,
            ..obs_take_request("m2", "srt://observer-02")
        };
        let err = bridge2.take(&telemetry).expect_err("telemetry take is forbidden");
        assert_eq!(err, ObsError::ManualTakeRequired);
        assert_eq!(program(&config).await, before_program, "telemetry take must not change Program");
    });

    // ---- Final cross-check: UI, overlay hub and OBS all agree ----
    let snap = get_snapshot(&state).expect("final snapshot");
    let final_obs = runtime.block_on(program(&config));
    assert_eq!(final_obs, obs_scene_for(&snap.program_match_id));
    assert_eq!(
        state.hub().snapshot_now().program_match_id.as_deref(),
        Some(snap.program_match_id.as_str())
    );
    println!(
        "LIVE_OBS_OK program={} preview={} scene={}",
        snap.program_match_id, snap.preview_match_id, final_obs
    );
}

#[test]
fn live_obs_missing_scene_take_and_panic_fail_closed() {
    if !live_enabled() {
        eprintln!("SKIP live_obs_missing_scene_take_and_panic_fail_closed: set HABIFF_CAST_LIVE_OBS=1");
        return;
    }
    let _serial = LIVE_OBS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    let config = obs_config_from_env();
    let raw = runtime.block_on(raw_client(&config));
    runtime.block_on(async {
        ensure_volatile_inputs(&raw, &config).await;
        reset_obs(&raw).await;
    });

    // A controller configured with a standby scene that does not exist must
    // reject PANIC before any mutation.
    let mut bad_config = config.clone();
    bad_config.standby_scene = "STANDBY / DOES NOT EXIST".to_string();
    let mut controller = ObsController::new(
        ObwsTransport::new(config.host.clone(), config.port, config.password.clone()),
        bad_config,
    );
    runtime.block_on(async {
        controller.connect().await.expect("connect");
        let err = controller
            .panic_standby("missing standby scene")
            .await
            .expect_err("missing standby scene must fail");
        assert!(matches!(err, ObsError::PrecheckFailed(_)), "unexpected error: {err:?}");
        assert!(!controller.panic_active(), "failed PANIC must stay fail closed");
        assert_eq!(program(&config).await, "Director - Match 1", "failed PANIC must leave Program unchanged");
        assert!(!muted(&raw, "Desktop Capture").await, "failed PANIC must not mute captures");
        let err = controller
            .take_macro(&obs_take_request("m99", "srt://observer-99"), &cast_obs::NoopOverlayNotifier)
            .await
            .expect_err("missing scene must fail the take precheck");
        assert!(matches!(err, ObsError::PrecheckFailed(_)), "unexpected error: {err:?}");
        assert_eq!(program(&config).await, "Director - Match 1");
    });
    println!("LIVE_OBS_FAIL_CLOSED_OK");
}

#[test]
fn live_obs_offline_fails_closed_when_obs_is_unreachable() {
    if std::env::var("HABIFF_CAST_LIVE_OBS_OFFLINE").as_deref() != Ok("1") {
        eprintln!("SKIP live_obs_offline_fails_closed_when_obs_is_unreachable: set HABIFF_CAST_LIVE_OBS_OFFLINE=1 with OBS stopped");
        return;
    }
    let _serial = LIVE_OBS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Port 1 is never an OBS server; this exercises the real ObwsTransport
    // reconnect + fail-closed path without needing OBS to be running.
    let mut config = obs_config_from_env();
    config.host = "127.0.0.1".to_string();
    config.port = 1;
    config.reconnect_base_ms = 100;
    config.reconnect_max_ms = 400;
    config.max_reconnect_attempts = 3;
    let bridge = CastObsBridge::spawn(
        ObsController::new(
            ObwsTransport::new(config.host.clone(), config.port, config.password.clone()),
            config,
        ),
        Duration::from_secs(5),
    );
    let state = AppState::new_with_obs(None, None, Arc::new(bridge)).expect("state");
    let before = get_snapshot(&state).unwrap();
    assert_eq!(before.program_match_id, "m1");

    let started = Instant::now();
    let error = take_stinger(&state).expect_err("TAKE must fail closed while OBS is unreachable");
    let elapsed = started.elapsed();
    assert!(matches!(error, habiff_cast_desktop_lib::DesktopError::Obs(_)), "error={error:?}");
    assert!(elapsed < Duration::from_secs(8), "bounded retry took {elapsed:?}");
    let snap = get_snapshot(&state).unwrap();
    assert_eq!(snap.program_match_id, "m1", "UI Program must stay unchanged");
    assert_eq!(snap.preview_match_id, "m2", "UI Preview must stay unchanged");
    assert!(!snap.panic_active);
    assert!(!snap.obs.connected, "obs={:?}", snap.obs);
    assert!(snap.obs.last_error.is_some(), "obs={:?}", snap.obs);
    assert!(snap.obs.last_action.as_deref().unwrap_or_default().starts_with("take -> "));
    assert_eq!(state.hub().snapshot_now().program_match_id.as_deref(), Some("m1"));
    assert!(snap.events.first().map(|e| e.description.contains("OBS TAKE FAILED")).unwrap_or(false));

    let error = panic_standby(&state).expect_err("PANIC must fail closed while OBS is unreachable");
    assert!(matches!(error, habiff_cast_desktop_lib::DesktopError::Obs(_)), "error={error:?}");
    let snap = get_snapshot(&state).unwrap();
    assert!(!snap.panic_active, "PANIC must not engage without OBS confirmation");
    assert_eq!(snap.program_match_id, "m1");
    assert!(!state.hub().snapshot_now().panic_active);

    // Replay tagging is fail-soft: the local clip is kept, the OBS error shown.
    let replays_before = snap.replays.len();
    let snap = tag_replay(&state, Some(10.0)).expect("replay tag stays fail-soft");
    assert_eq!(snap.replays.len(), replays_before + 1);
    let replay_error = snap.obs.last_error.clone().unwrap_or_default();
    assert!(
        replay_error.contains("save_replay") || replay_error.contains("reconnect failed"),
        "expected an OBS replay/save error, got {:?}",
        snap.obs
    );
    println!("LIVE_OBS_OFFLINE_OK elapsed_take_ms={}", elapsed.as_millis());
}

// Keep `ObsTransport` import used on all toolchains (trait bound helper).
#[allow(dead_code)]
fn _assert_transport<T: ObsTransport>() {}
