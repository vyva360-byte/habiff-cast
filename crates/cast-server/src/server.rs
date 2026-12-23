//! Embedded Axum HTTP + WebSocket server. Serves the overlay bundle and pushes
//! live JSON frames to OBS Browser Sources. Everything renders locally.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tower_http::cors::CorsLayer;

use crate::hub::{BroadcastSnapshot, OverlayHub};

const OVERLAY_SCOREBUG_HTML: &str = include_str!("../../../apps/overlays/overlay/scorebug.html");
const OVERLAY_TICKER_HTML: &str = include_str!("../../../apps/overlays/overlay/ticker.html");
const OVERLAY_INTERMISSION_HTML: &str =
    include_str!("../../../apps/overlays/overlay/intermission.html");
const OVERLAY_LOWER_THIRD_HTML: &str =
    include_str!("../../../apps/overlays/overlay/lower-third.html");
const OVERLAY_CSS: &str = include_str!("../../../apps/overlays/assets/overlay.css");
const OVERLAY_JS: &str = include_str!("../../../apps/overlays/assets/overlay.js");
const TOUCH_HTML: &str = include_str!("../static/touch.html");

/// Default address of the local overlay host.
pub const DEFAULT_BIND_ADDR: &str = "127.0.0.1:4880";
/// Overlay routes served under `/overlay/<name>`.
pub const OVERLAY_NAMES: [&str; 4] = ["scorebug", "ticker", "intermission", "lower-third"];

const TOUCH_TOKEN_TTL_MS: i64 = 86_400_000;
const TOUCH_AUTH_WINDOW_MS: i64 = 60_000;
const TOUCH_MAX_FAILURES: usize = 5;

/// Configuration for [`start_server`].
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Address to bind, for example `127.0.0.1:4880`.
    pub bind_addr: String,
    /// 6-digit touch director PIN. Generated when `None`.
    pub touch_pin: Option<String>,
    /// Optional directory that overrides embedded overlay files.
    pub overlay_dir: Option<PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: DEFAULT_BIND_ADDR.to_string(),
            touch_pin: None,
            overlay_dir: None,
        }
    }
}

/// Errors returned when starting the server.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("failed to bind {addr}: {source}")]
    Bind {
        addr: String,
        #[source]
        source: std::io::Error,
    },
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Commands emitted by the touch director WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TouchCommand {
    Take,
    PanicToggle,
    ReplayTag,
    NextLowerThird,
    PreviewMatch { index: usize },
    Sfx { pad_id: String },
}

/// Handle to a running overlay server.
pub struct ServerHandle {
    addr: SocketAddr,
    pin: String,
    commands: mpsc::Receiver<TouchCommand>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The generated (or configured) 6-digit touch director PIN.
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// Commands from authenticated touch controllers.
    pub fn commands(&mut self) -> &mut mpsc::Receiver<TouchCommand> {
        &mut self.commands
    }

    /// Gracefully stop the HTTP server.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = tokio::time::timeout(Duration::from_secs(5), join).await;
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Generate a random 6-digit PIN.
pub fn generate_pin() -> String {
    let mut rng = rand::thread_rng();
    format!("{:06}", rng.gen_range(0..1_000_000u32))
}

/// Bind and start the overlay server in a background task.
pub async fn start_server(
    config: ServerConfig,
    hub: Arc<OverlayHub>,
) -> Result<ServerHandle, ServerError> {
    let pin = config.touch_pin.unwrap_or_else(generate_pin);
    let (command_tx, command_rx) = mpsc::channel(64);
    let state = AppState {
        hub,
        touch: Arc::new(TouchState::new(pin.clone())),
        commands: command_tx,
        overlay_dir: config.overlay_dir.map(Arc::new),
    };
    let app = make_router(state);

    let listener = TcpListener::bind(&config.bind_addr)
        .await
        .map_err(|source| ServerError::Bind {
            addr: config.bind_addr.clone(),
            source,
        })?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        let _ = shutdown_rx.await;
    });
    let join = tokio::spawn(async move {
        let _ = server.await;
    });

    Ok(ServerHandle {
        addr,
        pin,
        commands: command_rx,
        shutdown_tx: Some(shutdown_tx),
        join: Some(join),
    })
}

#[derive(Clone)]
struct AppState {
    hub: Arc<OverlayHub>,
    touch: Arc<TouchState>,
    commands: mpsc::Sender<TouchCommand>,
    overlay_dir: Option<Arc<PathBuf>>,
}

struct TouchState {
    pin: String,
    tokens: Mutex<HashMap<String, i64>>,
    failures: Mutex<VecDeque<i64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinOutcome {
    Ok,
    Invalid,
    LockedOut,
}

impl TouchState {
    fn new(pin: String) -> Self {
        Self {
            pin,
            tokens: Mutex::new(HashMap::new()),
            failures: Mutex::new(VecDeque::new()),
        }
    }

    fn prune(queue: &mut VecDeque<i64>, now: i64) {
        while let Some(front) = queue.front() {
            if now.saturating_sub(*front) > TOUCH_AUTH_WINDOW_MS {
                queue.pop_front();
            } else {
                break;
            }
        }
    }

    fn check_pin(&self, pin: &str, now: i64) -> PinOutcome {
        let mut failures = self.failures.lock().expect("touch failures mutex");
        Self::prune(&mut failures, now);
        if failures.len() >= TOUCH_MAX_FAILURES {
            return PinOutcome::LockedOut;
        }
        if constant_time_eq(&self.pin, pin) {
            failures.clear();
            PinOutcome::Ok
        } else {
            failures.push_back(now);
            PinOutcome::Invalid
        }
    }

    fn issue_token(&self, now: i64) -> String {
        let bytes: [u8; 32] = rand::thread_rng().gen();
        let token = hex::encode(bytes);
        let mut tokens = self.tokens.lock().expect("touch tokens mutex");
        tokens.retain(|_, expires| *expires > now);
        tokens.insert(token.clone(), now.saturating_add(TOUCH_TOKEN_TTL_MS));
        token
    }

    fn validate_token(&self, token: &str, now: i64) -> bool {
        let mut tokens = self.tokens.lock().expect("touch tokens mutex");
        tokens.retain(|_, expires| *expires > now);
        tokens.contains_key(token)
    }
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn make_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .route("/api/snapshot", get(api_snapshot))
        .route("/overlay/{name}", get(overlay_page))
        .route("/overlay/assets/{file}", get(overlay_asset))
        .route("/ws/overlay", get(ws_overlay))
        .route("/touch", get(touch_page))
        .route("/touch/auth", post(touch_auth))
        .route("/ws/touch", get(ws_touch))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

fn embedded_overlay(name: &str) -> Option<&'static str> {
    match name {
        "scorebug" => Some(OVERLAY_SCOREBUG_HTML),
        "ticker" => Some(OVERLAY_TICKER_HTML),
        "intermission" => Some(OVERLAY_INTERMISSION_HTML),
        "lower-third" => Some(OVERLAY_LOWER_THIRD_HTML),
        _ => None,
    }
}

fn read_override(dir: Option<&PathBuf>, relative: &str) -> Option<String> {
    let path = dir?.join(relative);
    if path.is_file() {
        std::fs::read_to_string(path).ok()
    } else {
        None
    }
}

fn not_found(message: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "not_found", "message": message })),
    )
        .into_response()
}

async fn index() -> Json<Value> {
    Json(json!({
        "service": "cast-server",
        "version": env!("CARGO_PKG_VERSION"),
        "overlays": OVERLAY_NAMES.iter().map(|n| format!("/overlay/{n}")).collect::<Vec<_>>(),
        "websocket": "/ws/overlay",
        "touch": "/touch",
        "health": "/health"
    }))
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    let snapshot = state.hub.snapshot().await;
    Json(json!({
        "status": "ok",
        "service": "cast-server",
        "matches": snapshot.matches.len(),
        "clients": state.hub.subscriber_count(),
        "program_match_id": snapshot.program_match_id,
        "preview_match_id": snapshot.preview_match_id,
        "panic_active": snapshot.panic_active,
        "updated_at_ms": snapshot.updated_at_ms
    }))
}

async fn api_snapshot(State(state): State<AppState>) -> Json<BroadcastSnapshot> {
    Json(state.hub.snapshot().await)
}

async fn overlay_page(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let Some(embedded) = embedded_overlay(&name) else {
        return not_found("overlay not found");
    };
    let body = read_override(state.overlay_dir.as_deref(), &format!("overlay/{name}.html"))
        .unwrap_or_else(|| embedded.to_string());
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

async fn overlay_asset(State(state): State<AppState>, Path(file): Path<String>) -> Response {
    let (embedded, relative, content_type) = match file.as_str() {
        "overlay.css" => (OVERLAY_CSS, "assets/overlay.css", "text/css; charset=utf-8"),
        "overlay.js" => (
            OVERLAY_JS,
            "assets/overlay.js",
            "text/javascript; charset=utf-8",
        ),
        _ => return not_found("asset not found"),
    };
    let body = read_override(state.overlay_dir.as_deref(), relative)
        .unwrap_or_else(|| embedded.to_string());
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

async fn ws_overlay(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| overlay_socket(socket, state))
}

async fn overlay_socket(mut socket: WebSocket, state: AppState) {
    let hub = state.hub.clone();
    let mut frames = hub.subscribe();
    let initial = hub.frame_json().await;
    if socket.send(Message::Text(initial.into())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            frame = frames.recv() => {
                match frame {
                    Ok(frame) => {
                        if socket.send(Message::Text(frame.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let latest = hub.frame_json().await;
                        if socket.send(Message::Text(latest.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
                            if value.get("type").and_then(Value::as_str) == Some("ping") {
                                if socket.send(Message::Text("{\"type\":\"pong\"}".into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}

async fn touch_page() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        TOUCH_HTML,
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct AuthRequest {
    pin: String,
}

async fn touch_auth(State(state): State<AppState>, Json(request): Json<AuthRequest>) -> Response {
    let now = cast_schema::types::now_ms();
    match state.touch.check_pin(request.pin.trim(), now) {
        PinOutcome::Ok => {
            let token = state.touch.issue_token(now);
            Json(json!({
                "token": token,
                "expires_in_sec": TOUCH_TOKEN_TTL_MS / 1000
            }))
            .into_response()
        }
        PinOutcome::Invalid => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_pin", "message": "incorrect PIN" })),
        )
            .into_response(),
        PinOutcome::LockedOut => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": "locked_out",
                "message": "too many attempts; try again in 60 seconds"
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct TouchQuery {
    token: Option<String>,
    pin: Option<String>,
}

async fn ws_touch(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Query(query): Query<TouchQuery>,
) -> Response {
    let now = cast_schema::types::now_ms();
    let token_ok = query
        .token
        .as_deref()
        .map(|token| state.touch.validate_token(token, now))
        .unwrap_or(false);
    let pin_ok = query
        .pin
        .as_deref()
        .map(|pin| constant_time_eq(&state.touch.pin, pin.trim()))
        .unwrap_or(false);
    if !token_ok && !pin_ok {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "error": "unauthorized",
                "message": "a valid touch token or PIN is required"
            })),
        )
            .into_response();
    }
    ws.on_upgrade(move |socket| touch_socket(socket, state))
}

async fn touch_socket(mut socket: WebSocket, state: AppState) {
    let welcome = json!({
        "type": "welcome",
        "commands": ["take", "panic_toggle", "replay_tag", "next_lower_third", "preview_match", "sfx"]
    })
    .to_string();
    if socket.send(Message::Text(welcome.into())).await.is_err() {
        return;
    }
    while let Some(incoming) = socket.recv().await {
        match incoming {
            Ok(Message::Text(text)) => {
                let reply = handle_touch_message(text.as_str(), &state.commands).await;
                if socket
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

async fn handle_touch_message(text: &str, commands: &mpsc::Sender<TouchCommand>) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return json!({ "type": "error", "message": "invalid JSON" });
    };
    let message_type = value.get("type").and_then(Value::as_str).unwrap_or("");
    if message_type == "ping" {
        return json!({ "type": "pong" });
    }
    if message_type != "command" && value.get("action").is_none() {
        return json!({ "type": "error", "message": "expected {\"type\":\"command\",\"action\":\"...\"}" });
    }
    let action = value.get("action").and_then(Value::as_str).unwrap_or("");
    let command = match action {
        "take" => Some(TouchCommand::Take),
        "panic_toggle" | "panic" => Some(TouchCommand::PanicToggle),
        "replay_tag" | "replay" => Some(TouchCommand::ReplayTag),
        "next_lower_third" => Some(TouchCommand::NextLowerThird),
        "preview_match" => value
            .get("index")
            .and_then(Value::as_u64)
            .map(|index| TouchCommand::PreviewMatch {
                index: index as usize,
            }),
        "sfx" => {
            let pad_id = value
                .get("pad_id")
                .and_then(Value::as_str)
                .unwrap_or("horn")
                .to_string();
            Some(TouchCommand::Sfx { pad_id })
        }
        _ => None,
    };
    match command {
        Some(command) => match commands.send(command.clone()).await {
            Ok(()) => json!({ "type": "ack", "command": command }),
            Err(_) => json!({ "type": "error", "message": "command receiver closed" }),
        },
        None => json!({ "type": "error", "message": format!("unknown action: {action}") }),
    }
}
