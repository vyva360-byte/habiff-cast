//! CS2 GSI HTTP receiver integration test over a real local socket.

use cast_adapters::{AdapterMessage, Cs2GsiAdapter, Cs2GsiConfig};
use cast_schema::{BroadcastEventKind, ClockPhase, RosterLockManifest};
use serde_json::Value;
use tokio::sync::mpsc;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cs2_gsi_http_receiver_accepts_fixture_payloads() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/cs2_gsi_match.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&raw).unwrap();
    let lock: RosterLockManifest = serde_json::from_value(fixture["roster_lock"].clone()).unwrap();
    let steps = fixture["steps"].as_array().unwrap();

    let adapter = Cs2GsiAdapter::new(Cs2GsiConfig::default().with_roster_lock(lock));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::channel(256);
    let service = adapter.clone();
    let server = tokio::spawn(async move { service.run_on(listener, tx).await });

    let client = reqwest::Client::new();
    let mut events = Vec::new();
    let mut states = Vec::new();

    for step in steps {
        let payload = step["payload"].to_string();
        let response = client
            .post(format!("http://{addr}/gsi"))
            .header("content-type", "application/json")
            .body(payload)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success(), "GSI POST must succeed");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["ok"], true);

        // The handler sends every message before answering, so they are ready.
        while let Ok(message) = rx.try_recv() {
            match message {
                AdapterMessage::State(state) => states.push(*state),
                AdapterMessage::Event(event) => events.push(event),
                AdapterMessage::Health { .. } => {}
            }
        }
        // Give the handler a beat to flush any final message.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        while let Ok(message) = rx.try_recv() {
            match message {
                AdapterMessage::State(state) => states.push(*state),
                AdapterMessage::Event(event) => events.push(event),
                AdapterMessage::Health { .. } => {}
            }
        }
    }

    // Malformed payloads are rejected with 400.
    let bad = client
        .post(format!("http://{addr}/gsi"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status().as_u16(), 400);

    let final_state = adapter.snapshot().unwrap();
    assert_eq!(final_state.clock.phase, ClockPhase::PostMatch);
    assert_eq!(final_state.blue_score, 13);
    assert_eq!(final_state.orange_score, 12);
    assert_eq!(final_state.blue.name, "Kinetic");
    assert_eq!(final_state.orange.name, "Frostbite");
    assert!(final_state.roster_locked);
    assert_eq!(final_state.players.len(), 2);
    assert!(states
        .iter()
        .any(|s| s.clock.phase == ClockPhase::OvertimeCountUp));
    assert!(events
        .iter()
        .any(|e| e.kind == BroadcastEventKind::OvertimeStart));
    assert!(events
        .iter()
        .any(|e| e.kind == BroadcastEventKind::RoundEnd));
    assert!(events
        .iter()
        .any(|e| e.kind == BroadcastEventKind::MatchEnd));
    assert!(!events
        .iter()
        .any(|e| e.description.contains("lobby_")));

    drop(rx);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), server).await;
}
