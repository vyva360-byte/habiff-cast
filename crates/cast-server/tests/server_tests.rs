use std::sync::Arc;
use std::time::Duration;

use cast_server::{start_server, LowerThird, OverlayHub, ServerConfig, ServerHandle, TouchCommand};
use futures_util::{SinkExt, Stream, StreamExt};
use serde_json::{json, Value};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as WsMessage;

async fn start_demo() -> (ServerHandle, String) {
    let hub = Arc::new(OverlayHub::default_demo());
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        touch_pin: Some("123456".to_string()),
        overlay_dir: None,
    };
    let handle = start_server(config, hub).await.expect("server should start");
    let base = format!("http://{}", handle.local_addr());
    (handle, base)
}

async fn recv_json<S>(ws: &mut S) -> Value
where
    S: Stream<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let message = timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for websocket frame")
            .expect("websocket closed")
            .expect("websocket error");
        match message {
            WsMessage::Text(text) => {
                return serde_json::from_str(text.as_str()).expect("frame should be JSON");
            }
            WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            _ => continue,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlay_pages_assets_and_touch_page_are_served() {
    let (handle, base) = start_demo().await;
    let client = reqwest::Client::new();

    for name in ["scorebug", "ticker", "intermission", "lower-third"] {
        let response = client
            .get(format!("{base}/overlay/{name}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "overlay {name}");
        let content_type = response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(content_type.contains("text/html"), "content-type {content_type}");
        let body = response.text().await.unwrap();
        assert!(body.contains(&format!("data-overlay=\"{name}\"")));
        assert!(body.contains(&format!("data-testid=\"{name}\"")));
        assert!(body.contains("assets/overlay.js"));
        assert!(body.contains("assets/overlay.css"));
    }

    let css = client
        .get(format!("{base}/overlay/assets/overlay.css"))
        .send()
        .await
        .unwrap();
    assert_eq!(css.status(), 200);
    assert!(css
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/css"));
    let css_body = css.text().await.unwrap();
    assert!(css_body.contains("--solar"));
    assert!(css_body.contains("background: transparent"));

    let js = client
        .get(format!("{base}/overlay/assets/overlay.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(js.status(), 200);
    assert!(js
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("javascript"));
    assert!(js.text().await.unwrap().contains("WebSocket"));

    let touch = client.get(format!("{base}/touch")).send().await.unwrap();
    assert_eq!(touch.status(), 200);
    assert!(touch.text().await.unwrap().contains("TOUCH DIRECTOR"));

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_overlay_and_asset_return_404_and_index_lists_routes() {
    let (handle, base) = start_demo().await;
    let client = reqwest::Client::new();

    let missing = client.get(format!("{base}/overlay/nope")).send().await.unwrap();
    assert_eq!(missing.status(), 404);
    let body: Value = missing.json().await.unwrap();
    assert_eq!(body["error"], "not_found");

    let asset = client
        .get(format!("{base}/overlay/assets/secret.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(asset.status(), 404);

    let index: Value = client.get(format!("{base}/")).send().await.unwrap().json().await.unwrap();
    assert_eq!(index["service"], "cast-server");
    assert_eq!(index["overlays"].as_array().unwrap().len(), 4);

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_and_snapshot_expose_demo_matches_by_heat() {
    let (handle, base) = start_demo().await;
    let client = reqwest::Client::new();

    let health: Value = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["status"], "ok");
    assert_eq!(health["service"], "cast-server");
    assert_eq!(health["matches"], 4);
    assert_eq!(health["program_match_id"], "m1");
    assert_eq!(health["preview_match_id"], "m2");
    assert_eq!(health["panic_active"], false);

    let snapshot: Value = client
        .get(format!("{base}/api/snapshot"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let matches = snapshot["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 4);
    assert_eq!(snapshot["last_event"], Value::Null);
    assert_eq!(snapshot["watermark"], true);
    assert_eq!(matches[0]["match_id"], "m1");
    assert_eq!(matches[0]["clock"]["phase"], "REGULATION");
    assert_eq!(matches[1]["heat"]["level"], "high");
    assert_eq!(matches[3]["heat"]["level"], "low");
    assert_eq!(matches[0]["players"].as_array().unwrap().len(), 6);
    assert_eq!(matches[0]["players"][2]["boost"], 96);
    assert_eq!(matches[0]["players"][2]["is_supersonic"], true);

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hub_orders_matches_by_heat_score() {
    let hub = OverlayHub::default_demo();
    let snapshot = hub.snapshot().await;
    let ordered: Vec<&str> = snapshot
        .matches_by_heat()
        .iter()
        .map(|m| m.match_id.as_str())
        .collect();
    assert_eq!(ordered, vec!["m2", "m3", "m1", "m4"]);
    assert_eq!(snapshot.program().unwrap().match_id, "m1");
    assert!(snapshot.match_by_id("missing").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_overlay_sends_sync_then_broadcast_updates_and_pong() {
    let hub = Arc::new(OverlayHub::default_demo());
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        touch_pin: Some("123456".to_string()),
        overlay_dir: None,
    };
    let handle = start_server(config, hub.clone()).await.unwrap();
    let ws_url = format!("ws://{}/ws/overlay", handle.local_addr());
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url.as_str())
        .await
        .unwrap();

    let first = recv_json(&mut ws).await;
    assert_eq!(first["matches"].as_array().unwrap().len(), 4);
    assert_eq!(first["program_match_id"], "m1");
    assert_eq!(first["preview_match_id"], "m2");

    hub.update(|snapshot| {
        snapshot.preview_match_id = Some("m4".to_string());
        snapshot.lower_third = Some(LowerThird::new(
            "HALFTIME REPORT",
            "Obsidian lead 2-0",
            "#FF8A3D",
            true,
        ));
    })
    .await;

    let second = recv_json(&mut ws).await;
    assert_eq!(second["preview_match_id"], "m4");
    assert_eq!(second["lower_third"]["title"], "HALFTIME REPORT");
    assert_eq!(second["lower_third"]["visible"], true);

    ws.send(WsMessage::Text(
        json!({ "type": "ping" }).to_string().into(),
    ))
    .await
    .unwrap();
    let pong = recv_json(&mut ws).await;
    assert_eq!(pong["type"], "pong");

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn touch_auth_and_ws_touch_commands_are_delivered() {
    let (mut handle, base) = start_demo().await;
    let client = reqwest::Client::new();

    let wrong = client
        .post(format!("{base}/touch/auth"))
        .json(&json!({ "pin": "000000" }))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);

    let ok = client
        .post(format!("{base}/touch/auth"))
        .json(&json!({ "pin": "123456" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let auth: Value = ok.json().await.unwrap();
    let token = auth["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 64);
    assert_eq!(auth["expires_in_sec"], 86400);

    let ws_url = format!("ws://{}/ws/touch?token={}", handle.local_addr(), token);
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url.as_str())
        .await
        .unwrap();
    let welcome = recv_json(&mut ws).await;
    assert_eq!(welcome["type"], "welcome");

    ws.send(WsMessage::Text(
        json!({ "type": "command", "action": "preview_match", "index": 3 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let command = timeout(Duration::from_secs(3), handle.commands().recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(command, TouchCommand::PreviewMatch { index: 3 });
    let ack = recv_json(&mut ws).await;
    assert_eq!(ack["type"], "ack");
    assert_eq!(ack["command"]["type"], "preview_match");

    let cases = [
        (json!({ "type": "command", "action": "take" }), TouchCommand::Take),
        (
            json!({ "type": "command", "action": "panic_toggle" }),
            TouchCommand::PanicToggle,
        ),
        (
            json!({ "type": "command", "action": "replay_tag" }),
            TouchCommand::ReplayTag,
        ),
        (
            json!({ "type": "command", "action": "next_lower_third" }),
            TouchCommand::NextLowerThird,
        ),
        (
            json!({ "type": "command", "action": "sfx", "pad_id": "horn" }),
            TouchCommand::Sfx {
                pad_id: "horn".to_string(),
            },
        ),
    ];
    for (payload, expected) in cases {
        ws.send(WsMessage::Text(payload.to_string().into()))
            .await
            .unwrap();
        let received = timeout(Duration::from_secs(3), handle.commands().recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, expected);
        let ack = recv_json(&mut ws).await;
        assert_eq!(ack["type"], "ack");
    }

    // Unknown action returns an error and emits no command.
    ws.send(WsMessage::Text(
        json!({ "type": "command", "action": "explode" })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let error = recv_json(&mut ws).await;
    assert_eq!(error["type"], "error");
    assert!(timeout(Duration::from_millis(150), handle.commands().recv())
        .await
        .is_err());

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn touch_auth_locks_out_after_five_failures() {
    let (handle, base) = start_demo().await;
    let client = reqwest::Client::new();
    for attempt in 0..5 {
        let response = client
            .post(format!("{base}/touch/auth"))
            .json(&json!({ "pin": "999999" }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401, "attempt {attempt}");
    }
    let locked = client
        .post(format!("{base}/touch/auth"))
        .json(&json!({ "pin": "123456" }))
        .send()
        .await
        .unwrap();
    assert_eq!(locked.status(), 429);
    let body: Value = locked.json().await.unwrap();
    assert_eq!(body["error"], "locked_out");
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_touch_rejects_missing_credentials_and_accepts_pin_query() {
    let (mut handle, _base) = start_demo().await;

    let url = format!("ws://{}/ws/touch", handle.local_addr());
    let denied = tokio_tungstenite::connect_async(url.as_str()).await;
    match denied {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status(), 401);
        }
        other => panic!("expected HTTP 401, got {:?}", other.err()),
    }

    let url = format!("ws://{}/ws/touch?pin=123456", handle.local_addr());
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str())
        .await
        .unwrap();
    let welcome = recv_json(&mut ws).await;
    assert_eq!(welcome["type"], "welcome");
    ws.send(WsMessage::Text(
        json!({ "type": "command", "action": "take" })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let command = timeout(Duration::from_secs(3), handle.commands().recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(command, TouchCommand::Take);
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlay_dir_override_serves_custom_html_with_embedded_fallback() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("overlay")).unwrap();
    std::fs::write(
        dir.path().join("overlay/scorebug.html"),
        "<html>CUSTOM SCOREBUG</html>",
    )
    .unwrap();

    let hub = Arc::new(OverlayHub::default_demo());
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        touch_pin: Some("123456".to_string()),
        overlay_dir: Some(dir.path().to_path_buf()),
    };
    let handle = start_server(config, hub).await.unwrap();
    let base = format!("http://{}", handle.local_addr());

    let custom = reqwest::get(format!("{base}/overlay/scorebug"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(custom, "<html>CUSTOM SCOREBUG</html>");

    let ticker = reqwest::get(format!("{base}/overlay/ticker"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(ticker.contains("data-overlay=\"ticker\""));
    handle.shutdown().await;
}
