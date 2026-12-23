//! Integration tests for the Bitfocus Companion WebSocket bridge.

use std::time::Duration;

use cast_hardware::companion::{
    start_companion, CompanionConfig, CompanionState,
};
use cast_hardware::tally::HardwareAction;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

type ClientWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next_json(ws: &mut ClientWs) -> serde_json::Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
            .await
            .expect("timed out waiting for a frame")
            .expect("websocket closed")
            .expect("websocket error");
        if let Message::Text(text) = msg {
            return serde_json::from_str(text.as_str()).expect("server sent invalid json");
        }
    }
}

async fn send_text(ws: &mut ClientWs, text: &str) {
    ws.send(Message::Text(text.to_string().into()))
        .await
        .expect("send failed");
}

fn sample_state() -> CompanionState {
    CompanionState {
        program: Some(0),
        preview: Some(1),
        panic: false,
        heat: vec![45, 70],
        matches: vec![
            "OBSIDIAN vs APEX NOVA".to_string(),
            "VANGUARD vs SOLAR IX".to_string(),
        ],
    }
}

#[tokio::test]
async fn companion_greets_sends_commands_and_broadcasts_state() {
    let mut handle = start_companion(
        CompanionConfig::new("127.0.0.1:0"),
        sample_state(),
    )
    .await
    .expect("bridge should start on an ephemeral port");
    let url = format!("ws://{}", handle.local_addr());

    let (mut client, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("client 1 should connect");

    // 1. Immediate state greeting.
    let greeting = next_json(&mut client).await;
    assert_eq!(greeting["type"], "state");
    assert_eq!(greeting["program"], 0);
    assert_eq!(greeting["preview"], 1);
    assert_eq!(greeting["panic"], false);
    assert_eq!(greeting["heat"], serde_json::json!([45, 70]));
    assert_eq!(greeting["matches"].as_array().unwrap().len(), 2);

    // 2. Tagged action object.
    send_text(&mut client, "{\"type\":\"command\",\"action\":{\"type\":\"take\"}}").await;
    let action = tokio::time::timeout(
        Duration::from_secs(2),
        handle.command_receiver().recv(),
    )
    .await
    .expect("timed out waiting for take action");
    assert_eq!(action, Some(HardwareAction::Take));

    // 3. Flat action with an index.
    send_text(
        &mut client,
        "{\"type\":\"command\",\"action\":\"preview_match\",\"index\":3}",
    )
    .await;
    let action = tokio::time::timeout(
        Duration::from_secs(2),
        handle.command_receiver().recv(),
    )
    .await
    .expect("timed out waiting for preview action");
    assert_eq!(action, Some(HardwareAction::PreviewMatch { index: 3 }));

    // 4. Flat soundboard action.
    send_text(
        &mut client,
        "{\"type\":\"command\",\"action\":\"soundboard\",\"pad_id\":\"horn\"}",
    )
    .await;
    let action = tokio::time::timeout(
        Duration::from_secs(2),
        handle.command_receiver().recv(),
    )
    .await
    .expect("timed out waiting for soundboard action");
    assert_eq!(
        action,
        Some(HardwareAction::Soundboard {
            pad_id: "horn".to_string()
        })
    );

    // 5. Ping -> pong.
    send_text(&mut client, "{\"type\":\"ping\"}").await;
    let pong = next_json(&mut client).await;
    assert_eq!(pong["type"], "pong");

    // 6. Unknown action -> error frame, no command emitted.
    send_text(
        &mut client,
        "{\"type\":\"command\",\"action\":\"does_not_exist\"}",
    )
    .await;
    let error = next_json(&mut client).await;
    assert_eq!(error["type"], "error");
    assert!(error["message"].as_str().unwrap().contains("unknown action"));

    // 7. Second client gets the same greeting.
    let (mut client2, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("client 2 should connect");
    let greeting2 = next_json(&mut client2).await;
    assert_eq!(greeting2["type"], "state");
    assert_eq!(greeting2["program"], 0);

    // 8. Broadcast updated state to both clients.
    let updated = CompanionState {
        program: Some(1),
        preview: Some(0),
        panic: true,
        heat: vec![92, 12],
        matches: sample_state().matches,
    };
    handle.update_state(updated);
    let first_update = next_json(&mut client).await;
    let second_update = next_json(&mut client2).await;
    for update in [&first_update, &second_update] {
        assert_eq!(update["type"], "state");
        assert_eq!(update["program"], 1);
        assert_eq!(update["preview"], 0);
        assert_eq!(update["panic"], true);
        assert_eq!(update["heat"], serde_json::json!([92, 12]));
    }
    assert_eq!(handle.state().panic, true);

    handle.shutdown().await;
}

#[tokio::test]
async fn companion_reports_bad_messages_and_survives_client_disconnect() {
    let mut handle = start_companion(CompanionConfig::new("127.0.0.1:0"), CompanionState::default())
        .await
        .expect("bridge should start");
    let url = format!("ws://{}", handle.local_addr());

    let (mut client, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("client should connect");
    let greeting = next_json(&mut client).await;
    assert_eq!(greeting["type"], "state");
    assert_eq!(greeting["program"], serde_json::Value::Null);

    send_text(&mut client, "not json at all").await;
    let error = next_json(&mut client).await;
    assert_eq!(error["type"], "error");
    assert!(error["message"].as_str().unwrap().contains("invalid json"));

    send_text(&mut client, "{\"type\":\"command\"}").await;
    let error = next_json(&mut client).await;
    assert_eq!(error["type"], "error");
    assert!(error["message"].as_str().unwrap().contains("missing command action"));

    // Drop the first client abruptly; the server must accept a new one.
    drop(client);

    let (mut client2, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("bridge should still accept connections");
    let greeting2 = next_json(&mut client2).await;
    assert_eq!(greeting2["type"], "state");
    send_text(&mut client2, "{\"type\":\"take\"}").await;
    let action = tokio::time::timeout(
        Duration::from_secs(2),
        handle.command_receiver().recv(),
    )
    .await
    .expect("timed out waiting for action");
    assert_eq!(action, Some(HardwareAction::Take));

    handle.update_state(CompanionState {
        program: Some(2),
        preview: None,
        panic: false,
        heat: vec![10, 20, 30],
        matches: vec!["A".into(), "B".into(), "C".into()],
    });
    let update = next_json(&mut client2).await;
    assert_eq!(update["program"], 2);
    assert_eq!(update["heat"], serde_json::json!([10, 20, 30]));

    handle.shutdown().await;
}
