//! Live WebSocket test: a mock BakkesMod SOS feed over a real local socket.

use std::time::Duration;

use cast_adapters::{AdapterMessage, GameAdapter, RocketLeagueSosAdapter, SosConfig};
use cast_schema::{AdapterHealth, BroadcastEventKind, ClockPhase};
use futures_util::SinkExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sos_adapter_connects_to_live_websocket_and_streams_state() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let lines = [
            r#"{"type":"match_start"}"#,
            r#"{"type":"clock","seconds_remaining":1.0}"#,
            r#"{"type":"kickoff"}"#,
            r#"{"type":"goal","side":"blue","player":"Vex","ball_speed_kph":111,"score":{"blue":1,"orange":0}}"#,
        ];
        for line in lines {
            ws.send(Message::Text(line.into())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let _ = ws.close(None).await;
    });

    let config = SosConfig {
        url: format!("ws://{addr}"),
        countdown_seconds: 0,
        ..SosConfig::default()
    };
    let mut adapter = RocketLeagueSosAdapter::new(config);
    let (tx, mut rx) = mpsc::channel(512);
    let task = tokio::spawn(async move { adapter.run(tx).await });

    let deadline = tokio::time::Instant::now() + Duration::from_millis(1_600);
    let mut saw_healthy = false;
    let mut saw_regulation = false;
    let mut saw_goal_event = false;
    let mut saw_goal_state = false;

    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            message = rx.recv() => {
                match message {
                    Some(AdapterMessage::Health { health, .. }) => {
                        if health == AdapterHealth::Healthy { saw_healthy = true; }
                    }
                    Some(AdapterMessage::State(state)) => {
                        if state.clock.phase == ClockPhase::Regulation && state.blue_score == 0 {
                            saw_regulation = true;
                        }
                        if state.blue_score == 1 {
                            saw_goal_state = true;
                        }
                    }
                    Some(AdapterMessage::Event(event)) => {
                        if event.kind == BroadcastEventKind::Goal { saw_goal_event = true; }
                    }
                    None => break,
                }
            }
        }
    }

    assert!(saw_healthy, "adapter must report Healthy after the WebSocket connects");
    assert!(saw_regulation, "clock should reach REGULATION from countdown");
    assert!(saw_goal_event, "Goal event should arrive over the socket");
    assert!(saw_goal_state, "state snapshot with the goal score should arrive");

    drop(rx);
    let finished = tokio::time::timeout(Duration::from_secs(3), task).await;
    assert!(finished.is_ok(), "adapter run() should stop when the output channel closes");
    server.abort();
}
