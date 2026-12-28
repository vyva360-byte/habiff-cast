//! # cast-obs
//!
//! OBS Studio WebSocket v5 bridge for HABIFF CAST.
//!
//! - [`ObsController`] executes atomic Preview -> Take macros, enforces Studio
//!   Mode, rejects telemetry-initiated cuts, and provides the one-tap Panic
//!   Standby override.
//! - [`ObwsTransport`] is the real OBS WebSocket v5 transport (`obws`).
//! - [`testing::MockTransport`] is a deterministic in-memory OBS for tests.
//!
//! License: MIT OR Apache-2.0. No Azure dependencies.

pub mod audio_guard;
pub mod controller;
pub mod error;
pub mod testing;
pub mod transport;

pub use audio_guard::GlobalAudioGuard;
pub use controller::{
    reconnect_backoff_ms, ClearPanicReceipt, ConnectionState, Inventory, NoopOverlayNotifier,
    ObsConfig, ObsController, OverlayNotifier, PanicReceipt, ReplayRequest, TakeMacroRequest,
    TakeReceipt, TakeTrigger, DEFAULT_HOST, DEFAULT_PANIC_TRANSITION, DEFAULT_PORT,
    DEFAULT_STANDBY_SCENE, DEFAULT_STINGER_TRANSITION,
};
pub use error::ObsError;
pub use transport::{ObsTransport, ObwsTransport, TransportError};

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::testing::{MockTransport, ObsCall, RecordingOverlayNotifier};
    use super::*;

    fn config() -> ObsConfig {
        ObsConfig::default()
    }

    fn controller(mock: MockTransport) -> ObsController<MockTransport> {
        ObsController::new(mock, config())
    }

    fn request() -> TakeMacroRequest {
        TakeMacroRequest::producer(
            "Director - Match 2",
            "Observer SRT 01",
            "srt://observer-02:8890",
            "match-2",
        )
        .with_audio_cue("SFX_REDZONE_WHIP")
    }

    #[tokio::test]
    async fn connect_enforces_studio_mode_and_discovers_inventory() {
        let mock = MockTransport::new().with_studio_mode(false);
        let mut obs = controller(mock);
        obs.connect().await.unwrap();
        assert_eq!(obs.state(), ConnectionState::Connected);
        let inv = obs.inventory().unwrap();
        assert!(inv.studio_mode);
        assert_eq!(inv.program_scene, "Director - Match 1");
        assert!(inv.scenes.contains(&"Director - Match 2".to_string()));
        assert!(inv.inputs.contains(&"Observer SRT 01".to_string()));
        let mock = obs.transport();
        assert!(matches!(mock.calls[0], ObsCall::Connect));
        assert!(mock
            .calls
            .iter()
            .any(|c| matches!(c, ObsCall::SetStudioMode(true))));
    }

    #[tokio::test]
    async fn take_macro_executes_atomic_steps_in_order() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        let notifier = RecordingOverlayNotifier::new();

        let receipt = obs.take_macro(&request(), &notifier).await.unwrap();

        assert_eq!(
            receipt.steps,
            vec![
                "set_transition:Habiff Stinger@450ms",
                "preview_scene:Director - Match 2",
                "observer_source:Observer SRT 01=srt://observer-02:8890",
                "trigger_studio_transition",
                "overlay_switch:match-2",
                "audio_cue:SFX_REDZONE_WHIP",
            ]
        );
        assert!(receipt.stinger_fired);
        assert_eq!(receipt.target_scene, "Director - Match 2");
        assert_eq!(receipt.overlay_match_id, "match-2");
        assert_eq!(notifier.calls(), vec!["match-2".to_string()]);

        let mock = obs.transport();
        assert_eq!(mock.program_scene, "Director - Match 2");
        assert_eq!(
            mock.stinger_transition,
            Some(("Habiff Stinger".to_string(), 450))
        );
        assert_eq!(mock.input_settings.len(), 1);
        assert_eq!(mock.input_settings[0].0, "Observer SRT 01");
        assert_eq!(mock.input_settings[0].1["input"], "srt://observer-02:8890");

        // The mutating calls after connect happened in the exact macro order.
        let mutating: Vec<&ObsCall> = mock
            .mutating_calls()
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    ObsCall::SetTransition { .. }
                        | ObsCall::SetPreviewScene(_)
                        | ObsCall::SetProgramScene(_)
                        | ObsCall::SetInputSettings { .. }
                        | ObsCall::TriggerStudioTransition
                )
            })
            .collect();
        assert_eq!(
            mutating,
            vec![
                &ObsCall::SetTransition {
                    name: "Habiff Stinger".to_string(),
                    duration_ms: 450
                },
                &ObsCall::SetPreviewScene("Director - Match 2".to_string()),
                &ObsCall::SetInputSettings {
                    input: "Observer SRT 01".to_string(),
                    settings: mock.input_settings[0].1.clone(),
                },
                &ObsCall::TriggerStudioTransition,
            ]
        );
    }

    #[tokio::test]
    async fn telemetry_trigger_is_rejected_without_any_transport_mutation() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        let notifier = RecordingOverlayNotifier::new();
        let calls_before = obs.transport().calls.len();

        let mut telemetry_request = request();
        telemetry_request.trigger = TakeTrigger::Telemetry;
        let err = obs.take_macro(&telemetry_request, &notifier).await.unwrap_err();

        assert_eq!(err, ObsError::ManualTakeRequired);
        assert_eq!(obs.transport().program_scene, "Director - Match 1");
        assert_eq!(obs.transport().calls.len(), calls_before);
        assert!(notifier.calls().is_empty());
    }

    #[tokio::test]
    async fn take_precheck_missing_scene_leaves_no_mutations() {
        let mock = MockTransport::new().without_scene("Director - Match 2");
        let mut obs = controller(mock);
        obs.connect().await.unwrap();
        let mutator_count_before = obs.transport().mutating_calls().len();
        let notifier = RecordingOverlayNotifier::new();

        let err = obs.take_macro(&request(), &notifier).await.unwrap_err();

        match err {
            ObsError::PrecheckFailed(msg) => assert!(msg.contains("Director - Match 2")),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(obs.transport().program_scene, "Director - Match 1");
        assert_eq!(
            obs.transport().mutating_calls().len(),
            mutator_count_before
        );
        assert!(notifier.calls().is_empty());
    }

    #[tokio::test]
    async fn take_precheck_missing_observer_source_leaves_no_mutations() {
        let mock = MockTransport::new().without_input("Observer SRT 01");
        let mut obs = controller(mock);
        obs.connect().await.unwrap();
        let mutator_count_before = obs.transport().mutating_calls().len();
        let notifier = RecordingOverlayNotifier::new();

        let err = obs.take_macro(&request(), &notifier).await.unwrap_err();

        match err {
            ObsError::PrecheckFailed(msg) => {
                assert!(msg.contains("source `Observer SRT 01`"), "msg={msg}")
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(
            obs.transport().mutating_calls().len(),
            mutator_count_before
        );
        assert_eq!(obs.transport().program_scene, "Director - Match 1");
    }

    #[tokio::test]
    async fn enforces_studio_mode_before_preview() {
        let mock = MockTransport::new().with_studio_mode(false);
        let mut obs = controller(mock);
        obs.connect().await.unwrap(); // connect enables studio mode
        assert!(obs.transport().studio_mode);
        // Force it off again behind the controller's back to prove take re-enables it.
        obs.transport_mut().studio_mode = false;
        obs.transport_mut().calls.clear();
        let notifier = RecordingOverlayNotifier::new();

        obs.take_macro(&request(), &notifier).await.unwrap();

        let calls = &obs.transport().calls;
        let enable_idx = calls
            .iter()
            .position(|c| matches!(c, ObsCall::SetStudioMode(true)))
            .expect("studio mode must be enabled");
        let preview_idx = calls
            .iter()
            .position(|c| matches!(c, ObsCall::SetPreviewScene(_)))
            .expect("preview must be set");
        assert!(enable_idx < preview_idx);
        assert!(obs.transport().studio_mode);
        assert_eq!(obs.transport().program_scene, "Director - Match 2");
    }

    #[tokio::test]
    async fn preview_scene_never_changes_program() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        obs.preview_scene("STANDBY / INTERMISSION").await.unwrap();
        assert_eq!(obs.transport().program_scene, "Director - Match 1");
        assert_eq!(obs.transport().preview_scene, "STANDBY / INTERMISSION");
        assert!(matches!(
            obs.preview_scene("Does Not Exist").await,
            Err(ObsError::PrecheckFailed(_))
        ));
    }

    #[tokio::test]
    async fn panic_standby_cuts_mutes_captures_and_keeps_global_audio_live() {
        // Host Mic 2 starts muted: panic must restore it so the bus stays live.
        let mock = MockTransport::new().with_muted("Host Mic 2", true);
        let mut obs = controller(mock);
        obs.connect().await.unwrap();

        let receipt = obs.panic_standby("caster dropped / desktop risk").await.unwrap();

        assert_eq!(receipt.reason, "caster dropped / desktop risk");
        assert_eq!(receipt.previous_scene, "Director - Match 1");
        assert_eq!(receipt.standby_scene, "STANDBY / INTERMISSION");
        assert!(receipt.global_bus_live);
        assert_eq!(
            receipt.muted_sources,
            vec!["Desktop Capture".to_string(), "Game Capture".to_string()]
        );
        assert!(receipt.elapsed_ms < 150, "elapsed={}ms", receipt.elapsed_ms);
        assert!(obs.panic_active());

        let mock = obs.transport();
        assert_eq!(mock.program_scene, "STANDBY / INTERMISSION");
        assert!(mock.is_muted("Desktop Capture"));
        assert!(mock.is_muted("Game Capture"));
        assert!(!mock.is_muted("Host Mic 1"));
        assert!(!mock.is_muted("Host Mic 2"));
        assert!(!mock.is_muted("Soundboard Bus"));
        // The global bus inputs were never muted.
        assert!(mock
            .calls_of(|c| matches!(c, ObsCall::SetInputMuted { input, muted: true } if input.starts_with("Host Mic") || input == "Soundboard Bus"))
            .is_empty());
    }

    #[tokio::test]
    async fn clear_panic_restores_previous_scene_and_unmutes_sources() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        obs.panic_standby("test").await.unwrap();

        let clear = obs.clear_panic().await.unwrap().expect("panic was active");
        assert_eq!(clear.restored_scene, "Director - Match 1");
        assert!(clear.global_bus_live);
        assert_eq!(
            clear.unmuted_sources,
            vec!["Desktop Capture".to_string(), "Game Capture".to_string()]
        );
        let mock = obs.transport();
        assert_eq!(mock.program_scene, "Director - Match 1");
        assert!(!mock.is_muted("Desktop Capture"));
        assert!(!mock.is_muted("Game Capture"));
        assert!(!obs.panic_active());

        // Clearing again is a no-op.
        assert!(obs.clear_panic().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn panic_does_not_overwrite_previous_scene_when_already_active() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        let first = obs.panic_standby("first").await.unwrap();
        let second = obs.panic_standby("second").await.unwrap();
        assert_eq!(first.previous_scene, "Director - Match 1");
        assert_eq!(second.previous_scene, "Director - Match 1");
        assert_eq!(obs.transport().program_scene, "STANDBY / INTERMISSION");

        let clear = obs.clear_panic().await.unwrap().unwrap();
        assert_eq!(clear.restored_scene, "Director - Match 1");
    }

    #[tokio::test]
    async fn global_audio_guard_rejects_overlap_between_volatile_and_global() {
        let mut cfg = config();
        cfg.global_audio_inputs.push("Desktop Capture".to_string());
        let mut obs = ObsController::new(MockTransport::new(), cfg);
        obs.connect().await.unwrap();
        let mutator_count_before = obs.transport().mutating_calls().len();

        let err = obs.panic_standby("overlap").await.unwrap_err();
        assert!(matches!(err, ObsError::AudioGuardViolation(_)));
        assert_eq!(
            obs.transport().mutating_calls().len(),
            mutator_count_before
        );
        assert_eq!(obs.transport().program_scene, "Director - Match 1");
    }

    #[tokio::test]
    async fn global_audio_guard_rejects_missing_global_input_without_cut() {
        let mock = MockTransport::new().without_input("Soundboard Bus");
        let mut obs = controller(mock);
        obs.connect().await.unwrap();
        let mutator_count_before = obs.transport().mutating_calls().len();

        let err = obs.panic_standby("missing input").await.unwrap_err();
        match err {
            ObsError::AudioGuardViolation(msg) => assert!(msg.contains("Soundboard Bus")),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(
            obs.transport().mutating_calls().len(),
            mutator_count_before
        );
        assert_eq!(obs.transport().program_scene, "Director - Match 1");
    }

    #[tokio::test]
    async fn global_audio_guard_check_passes_on_default_rig_and_fails_if_muted() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        obs.global_audio_guard_check().await.unwrap();

        obs.transport_mut().muted.insert("Host Mic 1".to_string(), true);
        let err = obs.global_audio_guard_check().await.unwrap_err();
        assert!(matches!(err, ObsError::AudioGuardViolation(_)));
    }

    #[tokio::test]
    async fn reconnect_after_network_drop_within_3s() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        let notifier = RecordingOverlayNotifier::new();
        obs.take_macro(&request(), &notifier).await.unwrap();
        assert_eq!(obs.transport().program_scene, "Director - Match 2");

        // OBS restarts: connection drops and the first reconnect attempt fails.
        obs.transport_mut().drop_connection(1);
        let started = std::time::Instant::now();
        obs.reconnect().await.unwrap();
        let elapsed = started.elapsed();

        assert!(elapsed < Duration::from_secs(3), "elapsed={elapsed:?}");
        assert_eq!(obs.state(), ConnectionState::Connected);
        assert_eq!(obs.reconnect_delays(), &[250]);
        assert_eq!(obs.transport().program_scene, "Director - Match 2");
        assert!(obs.transport().studio_mode);
        assert_eq!(obs.transport().connect_attempts, 3);
        assert!(obs.inventory().is_some());
    }

    #[tokio::test]
    async fn reconnect_backoff_is_exponential_and_capped() {
        assert_eq!(reconnect_backoff_ms(0, 250, 5000), 250);
        assert_eq!(reconnect_backoff_ms(1, 250, 5000), 500);
        assert_eq!(reconnect_backoff_ms(2, 250, 5000), 1000);
        assert_eq!(reconnect_backoff_ms(3, 250, 5000), 2000);
        assert_eq!(reconnect_backoff_ms(4, 250, 5000), 4000);
        assert_eq!(reconnect_backoff_ms(5, 250, 5000), 5000);
        assert_eq!(reconnect_backoff_ms(50, 250, 5000), 5000);
    }

    #[tokio::test]
    async fn connect_gives_up_after_max_attempts() {
        let mock = MockTransport::new().with_connect_failures(10);
        let mut cfg = config();
        cfg.max_reconnect_attempts = 3;
        let mut obs = ObsController::new(mock, cfg);

        let started = std::time::Instant::now();
        let err = obs.connect().await.unwrap_err();
        let elapsed = started.elapsed();

        match err {
            ObsError::ReconnectFailed { attempts, .. } => assert_eq!(attempts, 3),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(obs.reconnect_delays(), &[250, 500]);
        assert_eq!(obs.state(), ConnectionState::Disconnected);
        assert_eq!(obs.transport().connect_attempts, 3);
        assert!(elapsed < Duration::from_secs(3), "elapsed={elapsed:?}");
    }

    #[tokio::test]
    async fn connect_recovers_after_two_failures_with_backoff() {
        let mock = MockTransport::new().with_connect_failures(2);
        let mut obs = controller(mock);
        let started = std::time::Instant::now();
        obs.connect().await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(obs.reconnect_delays(), &[250, 500]);
        assert_eq!(obs.transport().connect_attempts, 3);
        assert_eq!(obs.state(), ConnectionState::Connected);
    }

    #[tokio::test]
    async fn replay_buffer_save_records_tag_metadata() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        let before = cast_schema::types::now_ms();

        let replay = obs
            .save_replay_buffer_with_tag("match-2", "goal", "Vex")
            .await
            .unwrap();

        assert_eq!(replay.tag, "match-2:goal:Vex");
        assert_eq!(replay.match_id, "match-2");
        assert_eq!(replay.event_type, "goal");
        assert_eq!(replay.player, "Vex");
        assert!(replay.requested_at_ms >= before);
        assert_eq!(obs.transport().replay_saves, 1);
        assert!(obs
            .transport()
            .calls
            .iter()
            .any(|c| matches!(c, ObsCall::SaveReplayBuffer)));
    }

    #[tokio::test]
    async fn discover_returns_inventory_and_can_be_called_twice() {
        let mut obs = controller(MockTransport::new());
        let inv = obs.discover().await.unwrap();
        assert_eq!(inv.scenes.len(), 3);
        assert_eq!(inv.inputs.len(), 6);
        assert!(inv.studio_mode);
        assert_eq!(inv.preview_scene.as_deref(), Some("Director - Match 2"));
        let again = obs.discover().await.unwrap();
        assert_eq!(inv, again);
    }

    #[tokio::test]
    async fn panic_uses_hard_cut_transition_before_cutting_program() {
        let mut obs = controller(MockTransport::new());
        obs.connect().await.unwrap();
        obs.transport_mut().calls.clear();

        obs.panic_standby("stinger must not delay the cut").await.unwrap();
        assert_eq!(obs.transport().stinger_transition, Some(("Cut".to_string(), 0)));
        let mutating = obs.transport().mutating_calls();
        let cut_idx = mutating
            .iter()
            .position(|c| matches!(c, ObsCall::SetTransition { name, duration_ms } if name == "Cut" && *duration_ms == 0))
            .expect("panic must select the Cut transition");
        let program_idx = mutating
            .iter()
            .position(|c| matches!(c, ObsCall::SetProgramScene(s) if s == "STANDBY / INTERMISSION"))
            .expect("panic must cut Program to standby");
        assert!(cut_idx < program_idx, "Cut must be selected before the Program cut");

        obs.transport_mut().calls.clear();
        obs.transport_mut().stinger_transition = Some(("Habiff Stinger".to_string(), 450));
        obs.clear_panic().await.unwrap().expect("panic was active");
        assert_eq!(obs.transport().stinger_transition, Some(("Cut".to_string(), 0)));
        let mutating = obs.transport().mutating_calls();
        let cut_idx = mutating
            .iter()
            .position(|c| matches!(c, ObsCall::SetTransition { name, duration_ms } if name == "Cut" && *duration_ms == 0))
            .expect("panic clear must select the Cut transition");
        let restore_idx = mutating
            .iter()
            .position(|c| matches!(c, ObsCall::SetProgramScene(s) if s == "Director - Match 1"))
            .expect("panic clear must restore Program");
        assert!(cut_idx < restore_idx, "Cut must be selected before the Program restore");
    }

    #[test]
    fn config_defaults_panic_transition_to_cut() {
        let cfg = config();
        assert_eq!(cfg.panic_transition, "Cut");
        assert_eq!(cfg.stinger_duration_ms, 450);
        assert_eq!(cfg.stinger_transition, "Habiff Stinger");
    }

    #[tokio::test]
    async fn take_waits_for_obs_preview_confirmation_before_trigger() {
        // Real OBS 32.2 can acknowledge SetCurrentPreviewScene before Studio
        // Mode stages it; triggering too early cut Program to the OLD preview.
        let mut mock = MockTransport::new();
        mock.preview_scene = "STANDBY / INTERMISSION".to_string();
        mock.preview_commit_readbacks = 2;
        let mut obs = controller(mock);
        obs.connect().await.unwrap();
        let notifier = RecordingOverlayNotifier::new();

        let receipt = obs.take_macro(&request(), &notifier).await.unwrap();

        assert_eq!(receipt.target_scene, "Director - Match 2");
        assert_eq!(
            receipt.steps,
            vec![
                "set_transition:Habiff Stinger@450ms",
                "preview_scene:Director - Match 2",
                "observer_source:Observer SRT 01=srt://observer-02:8890",
                "trigger_studio_transition",
                "overlay_switch:match-2",
                "audio_cue:SFX_REDZONE_WHIP",
            ],
            "internal preview confirmation must not change the public step list"
        );
        let mock = obs.transport();
        assert_eq!(
            mock.program_scene, "Director - Match 2",
            "trigger must cut to the confirmed preview, not the stale one"
        );
        let mutating = mock.mutating_calls();
        let preview_idx = mutating
            .iter()
            .position(|c| matches!(c, ObsCall::SetPreviewScene(s) if s == "Director - Match 2"))
            .expect("preview step");
        let trigger_idx = mutating
            .iter()
            .position(|c| matches!(c, ObsCall::TriggerStudioTransition))
            .expect("trigger step");
        assert!(preview_idx < trigger_idx);
        let reads = mock
            .calls
            .iter()
            .filter(|c| matches!(c, ObsCall::CurrentPreviewScene))
            .count();
        assert!(
            reads >= 3,
            "expected readback polling until the preview committed, got {reads} reads"
        );
    }

    #[tokio::test]
    async fn config_debug_redacts_password() {
        let mut cfg = config();
        cfg.password = Some("super-secret-password".to_string());
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("super-secret-password"));
        assert!(debug.contains("redacted"));
    }
}
