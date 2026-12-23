//! Cross-platform integration tests for the Director overlay bridge: the
//! touch-director WebSocket drives the same state that OBS Browser Sources see.

use std::time::Duration;

use cast_server::TouchCommand;
use futures_util::{SinkExt, StreamExt};
use habiff_cast_desktop_lib::{apply_touch, start_overlay_bridge, AppState};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn next_json(ws: &mut Socket) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for WebSocket frame")
            .expect("WebSocket closed")
            .expect("WebSocket error");
        if let WsMessage::Text(text) = message {
            return serde_json::from_str(text.as_str()).expect("JSON frame");
        }
    }
}

async fn wait_for_field(ws: &mut Socket, field: &str, expected: &str) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let message = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("timed out waiting for overlay frame")
            .expect("WebSocket closed")
            .expect("WebSocket error");
        if let WsMessage::Text(text) = message {
            let value: Value = serde_json::from_str(text.as_str()).expect("JSON frame");
            if value.get(field).and_then(Value::as_str) == Some(expected) {
                return value;
            }
        }
    }
}

#[test]
fn apply_touch_controls_director_state_and_overlay_hub() {
    let state = AppState::new();
    assert_eq!(
        state.hub().snapshot_now().program_match_id.as_deref(),
        Some("m1")
    );
    assert_eq!(
        state.hub().snapshot_now().preview_match_id.as_deref(),
        Some("m2")
    );

    apply_touch(&state, TouchCommand::PreviewMatch { index: 2 }).unwrap();
    assert_eq!(
        state.hub().snapshot_now().preview_match_id.as_deref(),
        Some("m3")
    );
    apply_touch(&state, TouchCommand::Take).unwrap();
    let snapshot = state.hub().snapshot_now();
    assert_eq!(snapshot.program_match_id.as_deref(), Some("m3"));
    assert_eq!(snapshot.preview_match_id.as_deref(), Some("m1"));

    apply_touch(&state, TouchCommand::PanicToggle).unwrap();
    assert!(state.hub().snapshot_now().panic_active);
    assert!(apply_touch(&state, TouchCommand::Take).is_err());
    assert_eq!(
        state.hub().snapshot_now().program_match_id.as_deref(),
        Some("m3")
    );
    apply_touch(&state, TouchCommand::PanicToggle).unwrap();
    assert!(!state.hub().snapshot_now().panic_active);

    apply_touch(&state, TouchCommand::NextLowerThird).unwrap();
    assert_eq!(
        state
            .hub()
            .snapshot_now()
            .lower_third
            .as_ref()
            .map(|l| l.visible),
        Some(true)
    );
    apply_touch(&state, TouchCommand::NextLowerThird).unwrap();
    assert_eq!(
        state
            .hub()
            .snapshot_now()
            .lower_third
            .as_ref()
            .map(|l| l.visible),
        Some(false)
    );
    apply_touch(&state, TouchCommand::ReplayTag).unwrap();
    assert!(state.hub().snapshot_now().last_event.is_some());
    apply_touch(
        &state,
        TouchCommand::Sfx {
            pad_id: "horn".to_string(),
        },
    )
    .unwrap();
    assert!(apply_touch(&state, TouchCommand::PreviewMatch { index: 99 }).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlay_bridge_serves_hub_and_applies_touch_commands() {
    let state = AppState::new();
    let bridge = start_overlay_bridge(&state, "127.0.0.1:0").await.unwrap();
    let addr = bridge.addr;
    let pin = bridge.pin.clone();
    let pump_state = state.clone();
    let pump = tokio::spawn(bridge.pump(pump_state));

    let (mut overlay_ws, _) = connect_async(format!("ws://{addr}/ws/overlay"))
        .await
        .unwrap();
    let first = next_json(&mut overlay_ws).await;
    assert_eq!(first["program_match_id"], "m1");
    assert_eq!(first["preview_match_id"], "m2");

    let (mut touch_ws, _) = connect_async(format!("ws://{addr}/ws/touch?pin={pin}"))
        .await
        .unwrap();
    let welcome = next_json(&mut touch_ws).await;
    assert_eq!(welcome["type"], "welcome");

    touch_ws
        .send(WsMessage::Text(
            json!({ "type": "command", "action": "preview_match", "index": 2 })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let previewed = wait_for_field(&mut overlay_ws, "preview_match_id", "m3").await;
    assert_eq!(previewed["program_match_id"], "m1");

    touch_ws
        .send(WsMessage::Text(
            json!({ "type": "command", "action": "take" })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let taken = wait_for_field(&mut overlay_ws, "program_match_id", "m3").await;
    assert_eq!(taken["preview_match_id"], "m1");

    let health: Value = reqwest::get(format!("http://{addr}/health"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["program_match_id"], "m3");

    let _ = touch_ws.close(None).await;
    let _ = overlay_ws.close(None).await;
    pump.abort();
}
