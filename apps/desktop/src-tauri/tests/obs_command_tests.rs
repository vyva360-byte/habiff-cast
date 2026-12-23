//! Integration tests: Director commands drive the OBS bridge through the
//! exact same entry points the Tauri command wrappers call.

use std::sync::Arc;

use cast_obs::TakeMacroRequest;
use cast_server::TouchCommand;
use habiff_cast_desktop_lib::{
    apply_touch_with_obs, get_snapshot, tag_replay_with_obs, take_stinger_with_obs,
    panic_standby_with_obs, AppState, MockObsBridge,
};

fn test_state() -> (AppState, MockObsBridge) {
    let mock = MockObsBridge::new();
    let state = AppState::new_with_obs(None, None, Arc::new(mock.clone())).unwrap();
    (state, mock)
}

#[tokio::test]
async fn take_command_path_fires_obs_stinger_macro() {
    let (state, mock) = test_state();
    let snapshot = take_stinger_with_obs(&state).await.unwrap();

    assert_eq!(snapshot.program_match_id, "m2");
    assert_eq!(snapshot.preview_match_id, "m1");
    assert!(snapshot.obs.connected);

    let calls = mock.calls();
    assert_eq!(calls.len(), 1, "take must call OBS exactly once: {calls:?}");
    assert!(calls[0].starts_with("take:Director - Match 2:Observer SRT 01:m2"));
}

#[tokio::test]
async fn panic_command_path_cuts_obs_and_restores_it() {
    let (state, mock) = test_state();

    let snapshot = panic_standby_with_obs(&state).await.unwrap();
    assert!(snapshot.panic_active);
    assert_eq!(snapshot.program_match_id, "m1");

    let snapshot = panic_standby_with_obs(&state).await.unwrap();
    assert!(!snapshot.panic_active);
    assert_eq!(snapshot.program_match_id, "m1");

    let calls = mock.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].starts_with("panic:on"));
    assert!(calls[1].starts_with("panic:off"));
}

#[tokio::test]
async fn replay_command_path_saves_obs_replay_buffer() {
    let (state, mock) = test_state();
    let snapshot = tag_replay_with_obs(&state, Some(15.0)).await.unwrap();

    assert_eq!(snapshot.replays.len(), 1);
    let calls = mock.calls();
    assert_eq!(calls, vec!["replay:m1:replay_tagged:"]);
}

#[tokio::test]
async fn obs_failure_does_not_roll_back_manual_take() {
    let (state, mock) = test_state();
    mock.fail_next();

    let snapshot = take_stinger_with_obs(&state).await.unwrap();
    assert_eq!(snapshot.program_match_id, "m2", "operator's cut must stick");
    assert!(snapshot.obs.last_error.is_some() || {
        let snap = get_snapshot(&state).unwrap();
        snap.events
            .iter()
            .any(|event| event.description.contains("OBS take did not complete"))
    });
}

#[tokio::test]
async fn touch_take_and_panic_also_drive_obs() {
    let (state, mock) = test_state();
    apply_touch_with_obs(&state, TouchCommand::PreviewMatch { index: 2 })
        .await
        .unwrap();
    apply_touch_with_obs(&state, TouchCommand::Take).await.unwrap();
    apply_touch_with_obs(&state, TouchCommand::PanicToggle)
        .await
        .unwrap();

    let calls = mock.calls();
    assert!(calls.iter().any(|c| c.starts_with("take:")), "{calls:?}");
    assert!(calls.iter().any(|c| c.starts_with("panic:on")), "{calls:?}");
}

#[test]
fn mock_obs_bridge_contract_is_used_by_command_core() {
    let mock = MockObsBridge::new();
    assert!(mock.calls().is_empty());
    let _ = TakeMacroRequest::producer("scene", "source", "srt://x", "m1");
}