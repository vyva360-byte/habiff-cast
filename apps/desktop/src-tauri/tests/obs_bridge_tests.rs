//! Integration tests: Director TAKE and PANIC commands drive the cast-obs
//! bridge (the real ObsController macro / standby logic over a mock OBS).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cast_obs::testing::{MockTransport, ObsCall};
use cast_obs::{ObsConfig, ObsController, ObsTransport, TransportError};
use cast_schema::events::BroadcastEventKind;
use cast_server::TouchCommand;
use habiff_cast_desktop_lib::{
    apply_touch, get_snapshot, obs_observer_source, obs_scene_for, obs_srt_url, panic_standby,
    take_stinger, AppState, CastObsBridge, DesktopError,
};
use serde_json::json;
use tokio::sync::Mutex;

/// Mock OBS shared between the test body and the bridge worker thread.
#[derive(Clone)]
struct SharedMock {
    inner: Arc<Mutex<MockTransport>>,
    connect_delay: Duration,
}

impl SharedMock {
    fn new(mock: MockTransport) -> Self {
        Self {
            inner: Arc::new(Mutex::new(mock)),
            connect_delay: Duration::ZERO,
        }
    }

    fn with_connect_delay(mut self, delay: Duration) -> Self {
        self.connect_delay = delay;
        self
    }

    fn inspect<R>(&self, f: impl FnOnce(&MockTransport) -> R) -> R {
        let guard = self
            .inner
            .try_lock()
            .expect("mock OBS must be idle between commands");
        f(&guard)
    }

    fn modify<R>(&self, f: impl FnOnce(&mut MockTransport) -> R) -> R {
        let mut guard = self
            .inner
            .try_lock()
            .expect("mock OBS must be idle between commands");
        f(&mut guard)
    }
}

#[async_trait]
impl ObsTransport for SharedMock {
    async fn connect(&mut self) -> Result<(), TransportError> {
        // Lets the timeout test hold a connection attempt open while the
        // Director command gives up and fails closed.
        if !self.connect_delay.is_zero() {
            tokio::time::sleep(self.connect_delay).await;
        }
        self.inner.lock().await.connect().await
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.inner.lock().await.disconnect().await
    }

    async fn list_scenes(&mut self) -> Result<Vec<String>, TransportError> {
        self.inner.lock().await.list_scenes().await
    }

    async fn list_inputs(&mut self) -> Result<Vec<String>, TransportError> {
        self.inner.lock().await.list_inputs().await
    }

    async fn current_program_scene(&mut self) -> Result<String, TransportError> {
        self.inner.lock().await.current_program_scene().await
    }

    async fn current_preview_scene(&mut self) -> Result<Option<String>, TransportError> {
        self.inner.lock().await.current_preview_scene().await
    }

    async fn set_current_program_scene(&mut self, scene: &str) -> Result<(), TransportError> {
        self.inner.lock().await.set_current_program_scene(scene).await
    }

    async fn set_current_preview_scene(&mut self, scene: &str) -> Result<(), TransportError> {
        self.inner.lock().await.set_current_preview_scene(scene).await
    }

    async fn studio_mode_enabled(&mut self) -> Result<bool, TransportError> {
        self.inner.lock().await.studio_mode_enabled().await
    }

    async fn set_studio_mode_enabled(&mut self, enabled: bool) -> Result<(), TransportError> {
        self.inner.lock().await.set_studio_mode_enabled(enabled).await
    }

    async fn set_current_transition(
        &mut self,
        name: &str,
        duration_ms: u64,
    ) -> Result<(), TransportError> {
        self.inner
            .lock()
            .await
            .set_current_transition(name, duration_ms)
            .await
    }

    async fn set_input_settings(
        &mut self,
        input: &str,
        settings: serde_json::Value,
    ) -> Result<(), TransportError> {
        self.inner
            .lock()
            .await
            .set_input_settings(input, settings)
            .await
    }

    async fn set_input_muted(&mut self, input: &str, muted: bool) -> Result<(), TransportError> {
        self.inner.lock().await.set_input_muted(input, muted).await
    }

    async fn input_muted(&mut self, input: &str) -> Result<bool, TransportError> {
        self.inner.lock().await.input_muted(input).await
    }

    async fn trigger_studio_transition(&mut self) -> Result<(), TransportError> {
        self.inner.lock().await.trigger_studio_transition().await
    }

    async fn save_replay_buffer(&mut self) -> Result<(), TransportError> {
        self.inner.lock().await.save_replay_buffer().await
    }
}

fn test_obs_config() -> ObsConfig {
    ObsConfig {
        reconnect_base_ms: 5,
        reconnect_max_ms: 20,
        max_reconnect_attempts: 3,
        ..ObsConfig::default()
    }
}

fn state_with_mock(mock: MockTransport) -> (AppState, SharedMock) {
    let shared = SharedMock::new(mock);
    let controller = ObsController::new(shared.clone(), test_obs_config());
    let bridge = CastObsBridge::spawn(controller, Duration::from_secs(5));
    let state = AppState::new();
    state.attach_obs_bridge(Arc::new(bridge));
    (state, shared)
}

#[test]
fn take_drives_cast_obs_stinger_macro_through_bridge() {
    let (state, mock) = state_with_mock(MockTransport::new());
    let snap = take_stinger(&state).unwrap();

    assert_eq!(snap.program_match_id, "m2");
    assert_eq!(snap.preview_match_id, "m1");
    assert!(snap.obs.enabled);
    assert!(snap.obs.connected);
    assert!(
        snap.obs
            .last_action
            .as_deref()
            .unwrap_or_default()
            .starts_with("take -> Director - Match 2 in "),
        "last_action={:?}",
        snap.obs.last_action
    );
    assert!(snap.obs.last_error.is_none());
    assert_eq!(
        state.hub().snapshot_now().program_match_id.as_deref(),
        Some("m2")
    );

    let event = snap.events.first().unwrap();
    assert_eq!(event.kind, BroadcastEventKind::Custom);
    assert!(event.description.contains("OBS stinger fired"));
    assert_eq!(event.payload["macro"], "take_stinger");
    assert_eq!(event.payload["target_match_id"], "m2");
    assert_eq!(event.payload["previous_match_id"], "m1");
    assert_eq!(event.payload["trigger"], "manual_producer");
    assert_eq!(event.payload["obs"]["applied"], true);
    assert_eq!(event.payload["obs"]["stinger_fired"], true);
    assert_eq!(event.payload["obs"]["target_scene"], "Director - Match 2");
    assert_eq!(event.payload["obs"]["overlay_match_id"], "m2");
    assert_eq!(
        event.payload["obs"]["steps"],
        json!([
            "set_transition:Habiff Stinger@450ms",
            "preview_scene:Director - Match 2",
            "observer_source:Observer SRT 01=srt://observer-02:8890",
            "trigger_studio_transition",
            "overlay_switch:m2",
            "audio_cue:SFX_REDZONE_WHIP"
        ])
    );

    mock.inspect(|m| {
        assert_eq!(m.program_scene, "Director - Match 2");
        assert_eq!(
            m.stinger_transition,
            Some(("Habiff Stinger".to_string(), 450))
        );
        assert_eq!(m.input_settings.len(), 1);
        assert_eq!(m.input_settings[0].0, "Observer SRT 01");
        assert_eq!(m.input_settings[0].1["input"], "srt://observer-02:8890");
        assert_eq!(
            m.mutating_calls(),
            vec![
                &ObsCall::SetTransition {
                    name: "Habiff Stinger".to_string(),
                    duration_ms: 450
                },
                &ObsCall::SetPreviewScene("Director - Match 2".to_string()),
                &ObsCall::SetInputSettings {
                    input: "Observer SRT 01".to_string(),
                    settings: m.input_settings[0].1.clone()
                },
                &ObsCall::TriggerStudioTransition,
            ]
        );
    });
}

#[test]
fn take_fails_closed_when_obs_rejects_the_macro() {
    let (state, mock) = state_with_mock(MockTransport::new().without_scene("Director - Match 2"));
    let error = take_stinger(&state).unwrap_err();
    assert!(
        matches!(&error, DesktopError::Obs(message) if message.contains("Director - Match 2")),
        "error={error}"
    );

    let snap = get_snapshot(&state).unwrap();
    assert_eq!(snap.program_match_id, "m1");
    assert_eq!(snap.preview_match_id, "m2");
    assert!(snap.obs.enabled);
    assert!(!snap.obs.connected);
    assert!(snap
        .obs
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("Director - Match 2"));
    assert_eq!(
        state.hub().snapshot_now().program_match_id.as_deref(),
        Some("m1")
    );

    let event = snap.events.first().unwrap();
    assert!(event.description.contains("OBS TAKE FAILED"));
    assert!(event.description.contains("Program stays on Match m1"));
    assert_eq!(event.payload["obs"]["applied"], false);
    assert_eq!(event.payload["obs"]["target_scene"], "Director - Match 2");

    // The precheck ran before any OBS mutation, so the stinger never fired.
    mock.inspect(|m| {
        assert_eq!(m.program_scene, "Director - Match 1");
        assert!(m.stinger_transition.is_none());
        assert!(m.mutating_calls().is_empty());
    });
}

#[test]
fn panic_drives_intermission_cut_and_clear_restores_obs() {
    let (state, mock) = state_with_mock(MockTransport::new());
    let snap = panic_standby(&state).unwrap();

    assert!(snap.panic_active);
    assert_eq!(snap.program_match_id, "m1");
    assert!(snap.obs.enabled);
    assert!(snap.obs.connected);
    assert!(snap
        .obs
        .last_action
        .as_deref()
        .unwrap_or_default()
        .starts_with("panic_on -> STANDBY / INTERMISSION in "));
    assert!(state.hub().snapshot_now().panic_active);

    let event = snap.events.first().unwrap();
    assert_eq!(event.kind, BroadcastEventKind::Intermission);
    assert!(event.description.contains("PANIC STANDBY ENGAGED"));
    assert_eq!(event.payload["panic_active"], true);
    assert_eq!(event.payload["obs"]["applied"], true);
    assert_eq!(event.payload["obs"]["standby_scene"], "STANDBY / INTERMISSION");
    assert_eq!(event.payload["obs"]["previous_scene"], "Director - Match 1");
    assert_eq!(event.payload["obs"]["global_bus_live"], true);
    assert_eq!(
        event.payload["obs"]["muted_sources"],
        json!(["Desktop Capture", "Game Capture"])
    );
    mock.inspect(|m| {
        assert_eq!(m.program_scene, "STANDBY / INTERMISSION");
        assert!(m.is_muted("Desktop Capture"));
        assert!(m.is_muted("Game Capture"));
        assert!(!m.is_muted("Host Mic 1"));
        assert!(!m.is_muted("Soundboard Bus"));
    });

    // TAKE is blocked while panic is active and must not touch OBS. PANIC
    // itself switched to the hard-cut transition, so the stinger must not be
    // selected and no transport calls may be sent.
    let calls_before_take = mock.inspect(|m| m.calls.len());
    assert_eq!(take_stinger(&state), Err(DesktopError::PanicActive));
    mock.inspect(|m| {
        assert_eq!(m.program_scene, "STANDBY / INTERMISSION");
        assert_eq!(
            m.stinger_transition,
            Some(("Cut".to_string(), 0)),
            "blocked TAKE must not switch OBS to the stinger"
        );
        assert_eq!(m.calls.len(), calls_before_take, "blocked TAKE must not send OBS calls");
    });

    let snap = panic_standby(&state).unwrap();
    assert!(!snap.panic_active);
    assert!(snap.obs.connected);
    assert!(snap
        .obs
        .last_action
        .as_deref()
        .unwrap_or_default()
        .starts_with("panic_off -> Director - Match 1 in "));
    let event = snap.events.first().unwrap();
    assert_eq!(event.kind, BroadcastEventKind::Custom);
    assert!(event.description.contains("PANIC CLEARED"));
    assert_eq!(event.payload["panic_active"], false);
    assert_eq!(event.payload["obs"]["applied"], true);
    assert_eq!(event.payload["obs"]["restored_scene"], "Director - Match 1");
    assert_eq!(event.payload["obs"]["global_bus_live"], true);
    assert_eq!(
        event.payload["obs"]["unmuted_sources"],
        json!(["Desktop Capture", "Game Capture"])
    );
    mock.inspect(|m| {
        assert_eq!(m.program_scene, "Director - Match 1");
        assert!(!m.is_muted("Desktop Capture"));
        assert!(!m.is_muted("Game Capture"));
    });
    assert!(!state.hub().snapshot_now().panic_active);

    // A normal TAKE works again after panic is cleared.
    let snap = take_stinger(&state).unwrap();
    assert_eq!(snap.program_match_id, "m2");
    mock.inspect(|m| assert_eq!(m.program_scene, "Director - Match 2"));
}

#[test]
fn panic_fails_closed_when_obs_is_unreachable() {
    let (state, mock) = state_with_mock(MockTransport::new().with_connect_failures(10));

    let error = panic_standby(&state).unwrap_err();
    assert!(matches!(error, DesktopError::Obs(_)), "error={error}");
    let snap = get_snapshot(&state).unwrap();
    assert!(!snap.panic_active);
    assert_eq!(snap.program_match_id, "m1");
    assert!(!snap.obs.connected);
    assert!(snap.obs.last_error.is_some());
    assert!(!state.hub().snapshot_now().panic_active);
    let event = snap.events.first().unwrap();
    assert!(event.description.contains("OBS PANIC CUT FAILED"));
    assert_eq!(event.payload["obs"]["applied"], false);
    mock.inspect(|m| {
        assert_eq!(m.program_scene, "Director - Match 1");
        assert!(m.mutating_calls().is_empty());
    });

    let error = take_stinger(&state).unwrap_err();
    assert!(matches!(error, DesktopError::Obs(_)), "error={error}");
    let snap = get_snapshot(&state).unwrap();
    assert_eq!(snap.program_match_id, "m1");
    assert_eq!(snap.preview_match_id, "m2");
    assert!(snap.events.first().unwrap().description.contains("OBS TAKE FAILED"));
    mock.inspect(|m| assert!(m.mutating_calls().is_empty()));
}

#[test]
fn panic_clear_keeps_standby_when_obs_goes_down() {
    let (state, mock) = state_with_mock(MockTransport::new());
    assert!(panic_standby(&state).unwrap().panic_active);

    // OBS drops while panic is active.
    mock.modify(|m| m.drop_connection(10));
    let error = panic_standby(&state).unwrap_err();
    assert!(matches!(error, DesktopError::Obs(_)), "error={error}");
    let snap = get_snapshot(&state).unwrap();
    assert!(
        snap.panic_active,
        "panic must stay engaged until OBS confirms the restore"
    );
    assert!(!snap.obs.connected);
    assert!(snap.obs.last_error.is_some());
    assert!(snap
        .events
        .first()
        .unwrap()
        .description
        .contains("OBS PANIC CLEAR FAILED"));
    assert!(state.hub().snapshot_now().panic_active);

    // OBS returns: clearing now restores the previous scene and unmutes capture.
    mock.modify(|m| m.fail_connects_remaining = 0);
    let snap = panic_standby(&state).unwrap();
    assert!(!snap.panic_active);
    assert!(snap.obs.connected);
    assert!(snap.events.first().unwrap().description.contains("PANIC CLEARED"));
    mock.inspect(|m| {
        assert_eq!(m.program_scene, "Director - Match 1");
        assert!(!m.is_muted("Desktop Capture"));
        assert!(!m.is_muted("Game Capture"));
    });
}

#[test]
fn touch_take_and_panic_drive_the_obs_bridge() {
    let (state, mock) = state_with_mock(MockTransport::new());
    apply_touch(&state, TouchCommand::PreviewMatch { index: 1 }).unwrap();
    let snap = apply_touch(&state, TouchCommand::Take).unwrap();
    assert_eq!(snap.program_match_id, "m2");
    mock.inspect(|m| assert_eq!(m.program_scene, "Director - Match 2"));

    let snap = apply_touch(&state, TouchCommand::PanicToggle).unwrap();
    assert!(snap.panic_active);
    mock.inspect(|m| assert_eq!(m.program_scene, "STANDBY / INTERMISSION"));
}

#[test]
fn timed_out_obs_take_fails_closed_and_keeps_program() {
    let mock = SharedMock::new(MockTransport::new()).with_connect_delay(Duration::from_millis(200));
    let controller = ObsController::new(mock.clone(), test_obs_config());
    let bridge = CastObsBridge::spawn(controller, Duration::from_millis(25));
    let state = AppState::new();
    state.attach_obs_bridge(Arc::new(bridge));

    let error = take_stinger(&state).unwrap_err();
    assert!(
        matches!(&error, DesktopError::Obs(message) if message.contains("timed out after 25 ms")),
        "error={error}"
    );
    let snap = get_snapshot(&state).unwrap();
    assert_eq!(snap.program_match_id, "m1", "timed out TAKE must not cut");
    assert_eq!(snap.preview_match_id, "m2");
    assert!(snap.obs.enabled);
    assert!(!snap.obs.connected);
    assert!(snap
        .obs
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("timed out after 25 ms"));
    assert!(snap
        .events
        .first()
        .unwrap()
        .description
        .contains("OBS TAKE FAILED"));
    assert_eq!(
        state.hub().snapshot_now().program_match_id.as_deref(),
        Some("m1")
    );
    // The worker enforces the deadline and cancels the slow connect, so the
    // timed-out macro never reaches OBS.
    mock.inspect(|m| {
        assert_eq!(m.program_scene, "Director - Match 1");
        assert!(m.mutating_calls().is_empty());
    });
}

#[test]
fn obs_helpers_map_scene_and_srt_feed() {
    assert_eq!(obs_scene_for("m1"), "Director - Match 1");
    assert_eq!(obs_scene_for("m12"), "Director - Match 12");
    assert_eq!(obs_scene_for("custom-id"), "Director - Match custom-id");
    assert_eq!(obs_srt_url("srt://observer-02"), "srt://observer-02:8890");
    assert_eq!(
        obs_srt_url("srt://observer-02:9000"),
        "srt://observer-02:9000"
    );
    assert_eq!(
        obs_srt_url("https://example.test/feed"),
        "https://example.test/feed"
    );
    assert_eq!(obs_observer_source(), "Observer SRT 01");
}
