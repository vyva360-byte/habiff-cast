//! Bitfocus Companion WebSocket bridge.
//!
//! Protocol (JSON text frames):
//!
//! Server -> client:
//! - `{"type":"state","program":0,"preview":1,"panic":false,"heat":[45,70],"matches":["..."]}`
//!   sent on connect and again on every state update.
//! - `{"type":"pong"}` in reply to `{"type":"ping"}`.
//! - `{"type":"error","message":"..."}` for malformed or unknown messages.
//!
//! Client -> server:
//! - `{"type":"command","action":{"type":"take"}}` (tagged action, same shape
//!   as [`HardwareAction`]).
//! - `{"type":"command","action":"take"|"panic_toggle"|"replay_tag"|"mute_master"|"refresh_overlay"}`
//! - `{"type":"command","action":"preview_match","index":2}`
//! - `{"type":"command","action":"soundboard","pad_id":"horn"}`

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::error::HardwareError;
use crate::tally::HardwareAction;

/// Default Companion WebSocket bridge address.
pub const DEFAULT_COMPANION_ADDR: &str = "127.0.0.1:4456";

/// Broadcast state mirrored to Companion / touch clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionState {
    pub program: Option<usize>,
    pub preview: Option<usize>,
    pub panic: bool,
    pub heat: Vec<u8>,
    pub matches: Vec<String>,
}

impl Default for CompanionState {
    fn default() -> Self {
        Self {
            program: None,
            preview: None,
            panic: false,
            heat: Vec::new(),
            matches: Vec::new(),
        }
    }
}

/// Messages sent from the bridge to connected clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompanionServerMessage {
    State {
        program: Option<usize>,
        preview: Option<usize>,
        panic: bool,
        heat: Vec<u8>,
        matches: Vec<String>,
    },
    Pong,
    Error {
        message: String,
    },
}

impl CompanionServerMessage {
    pub fn state(state: &CompanionState) -> Self {
        CompanionServerMessage::State {
            program: state.program,
            preview: state.preview,
            panic: state.panic,
            heat: state.heat.clone(),
            matches: state.matches.clone(),
        }
    }
}

/// Parsed client message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientCommand {
    Ping,
    Action(HardwareAction),
}

/// Parse one client text frame into a command.
pub fn parse_client_command(text: &str) -> Result<ClientCommand, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("invalid json: {e}"))?;
    let kind = value
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing message type".to_string())?;
    match kind {
        "ping" => Ok(ClientCommand::Ping),
        "command" => {
            let action = value
                .get("action")
                .ok_or_else(|| "missing command action".to_string())?;
            parse_action(action, &value)
        }
        // Convenience: flat `{"type":"take"}`.
        "take" => Ok(ClientCommand::Action(HardwareAction::Take)),
        "panic_toggle" => Ok(ClientCommand::Action(HardwareAction::PanicToggle)),
        "replay_tag" => Ok(ClientCommand::Action(HardwareAction::ReplayTag)),
        other => Err(format!("unknown message type `{other}`")),
    }
}

fn parse_action(
    action: &serde_json::Value,
    envelope: &serde_json::Value,
) -> Result<ClientCommand, String> {
    match action {
        serde_json::Value::String(name) => {
            let parsed = match name.as_str() {
                "take" => HardwareAction::Take,
                "panic_toggle" | "panic" => HardwareAction::PanicToggle,
                "replay_tag" | "replay" => HardwareAction::ReplayTag,
                "mute_master" => HardwareAction::MuteMaster,
                "refresh_overlay" => HardwareAction::RefreshOverlay,
                "preview_match" => {
                    let index = envelope
                        .get("index")
                        .and_then(|v| v.as_u64())
                        .ok_or_else(|| "preview_match requires a non-negative index".to_string())?;
                    HardwareAction::PreviewMatch {
                        index: index as usize,
                    }
                }
                "soundboard" => {
                    let pad_id = envelope
                        .get("pad_id")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "soundboard requires pad_id".to_string())?;
                    HardwareAction::Soundboard {
                        pad_id: pad_id.to_string(),
                    }
                }
                other => return Err(format!("unknown action `{other}`")),
            };
            Ok(ClientCommand::Action(parsed))
        }
        serde_json::Value::Object(_) => {
            let parsed: HardwareAction = serde_json::from_value(action.clone())
                .map_err(|e| format!("invalid action: {e}"))?;
            Ok(ClientCommand::Action(parsed))
        }
        _ => Err("command action must be a string or object".to_string()),
    }
}

/// Companion bridge configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionConfig {
    pub bind_addr: String,
}

impl Default for CompanionConfig {
    fn default() -> Self {
        Self {
            bind_addr: DEFAULT_COMPANION_ADDR.to_string(),
        }
    }
}

impl CompanionConfig {
    pub fn new(bind_addr: impl Into<String>) -> Self {
        Self {
            bind_addr: bind_addr.into(),
        }
    }
}

/// Running Companion bridge handle.
pub struct CompanionHandle {
    local_addr: SocketAddr,
    state_tx: watch::Sender<CompanionState>,
    command_rx: mpsc::Receiver<HardwareAction>,
    shutdown_tx: watch::Sender<bool>,
    join: Option<JoinHandle<()>>,
}

impl CompanionHandle {
    /// Actual bound address (useful when binding to port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Channel of hardware actions received from Companion clients.
    pub fn command_receiver(&mut self) -> &mut mpsc::Receiver<HardwareAction> {
        &mut self.command_rx
    }

    /// Push a new state snapshot to every connected client.
    pub fn update_state(&self, state: CompanionState) {
        let _ = self.state_tx.send(state);
    }

    /// Latest state snapshot.
    pub fn state(&self) -> CompanionState {
        self.state_tx.borrow().clone()
    }

    /// Close the listener and all connections.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(join) = self.join.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), join).await;
        }
    }
}

impl Drop for CompanionHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(join) = self.join.take() {
            join.abort();
        }
    }
}

/// Bind the WebSocket bridge and start accepting Companion clients.
pub async fn start_companion(
    config: CompanionConfig,
    initial_state: CompanionState,
) -> Result<CompanionHandle, HardwareError> {
    let listener = TcpListener::bind(&config.bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let (state_tx, state_rx) = watch::channel(initial_state);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (command_tx, command_rx) = mpsc::channel::<HardwareAction>(64);
    let join = tokio::spawn(accept_loop(listener, state_rx, shutdown_rx, command_tx));
    Ok(CompanionHandle {
        local_addr,
        state_tx,
        command_rx,
        shutdown_tx,
        join: Some(join),
    })
}

async fn accept_loop(
    listener: TcpListener,
    state_rx: watch::Receiver<CompanionState>,
    mut shutdown_rx: watch::Receiver<bool>,
    command_tx: mpsc::Sender<HardwareAction>,
) {
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let state_rx = state_rx.clone();
                        let shutdown_rx = shutdown_rx.clone();
                        let command_tx = command_tx.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, state_rx, shutdown_rx, command_tx).await;
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }
}

async fn handle_connection(
    stream: TcpStream,
    mut state_rx: watch::Receiver<CompanionState>,
    mut shutdown_rx: watch::Receiver<bool>,
    command_tx: mpsc::Sender<HardwareAction>,
) -> Result<(), HardwareError> {
    let ws = tokio_tungstenite::accept_async(stream)
        .await
        .map_err(|e| HardwareError::WebSocket(e.to_string()))?;
    let (mut sink, mut incoming) = ws.split();

    // Greet with the current state immediately.
    let greeting = serde_json::to_string(&CompanionServerMessage::state(&state_rx.borrow()))?;
    sink.send(Message::Text(greeting.into()))
        .await
        .map_err(|e| HardwareError::WebSocket(e.to_string()))?;

    loop {
        tokio::select! {
            frame = incoming.next() => {
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        match parse_client_command(text.as_str()) {
                            Ok(ClientCommand::Ping) => {
                                let reply = serde_json::to_string(&CompanionServerMessage::Pong)?;
                                if sink.send(Message::Text(reply.into())).await.is_err() {
                                    break;
                                }
                            }
                            Ok(ClientCommand::Action(action)) => {
                                if command_tx.send(action).await.is_err() {
                                    break;
                                }
                            }
                            Err(message) => {
                                let reply = serde_json::to_string(&CompanionServerMessage::Error { message })?;
                                if sink.send(Message::Text(reply.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            changed = state_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let snapshot = state_rx.borrow().clone();
                let message = serde_json::to_string(&CompanionServerMessage::state(&snapshot))?;
                if sink.send(Message::Text(message.into())).await.is_err() {
                    break;
                }
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ping_and_flat_commands() {
        assert_eq!(parse_client_command("{\"type\":\"ping\"}"), Ok(ClientCommand::Ping));
        assert_eq!(
            parse_client_command("{\"type\":\"command\",\"action\":\"take\"}"),
            Ok(ClientCommand::Action(HardwareAction::Take))
        );
        assert_eq!(
            parse_client_command("{\"type\":\"command\",\"action\":\"panic_toggle\"}"),
            Ok(ClientCommand::Action(HardwareAction::PanicToggle))
        );
        assert_eq!(
            parse_client_command("{\"type\":\"command\",\"action\":\"replay_tag\"}"),
            Ok(ClientCommand::Action(HardwareAction::ReplayTag))
        );
        assert_eq!(
            parse_client_command("{\"type\":\"command\",\"action\":\"preview_match\",\"index\":3}"),
            Ok(ClientCommand::Action(HardwareAction::PreviewMatch { index: 3 }))
        );
        assert_eq!(
            parse_client_command("{\"type\":\"command\",\"action\":\"soundboard\",\"pad_id\":\"horn\"}"),
            Ok(ClientCommand::Action(HardwareAction::Soundboard {
                pad_id: "horn".into()
            }))
        );
    }

    #[test]
    fn parses_tagged_action_objects() {
        assert_eq!(
            parse_client_command("{\"type\":\"command\",\"action\":{\"type\":\"take\"}}"),
            Ok(ClientCommand::Action(HardwareAction::Take))
        );
        assert_eq!(
            parse_client_command(
                "{\"type\":\"command\",\"action\":{\"type\":\"preview_match\",\"index\":2}}"
            ),
            Ok(ClientCommand::Action(HardwareAction::PreviewMatch { index: 2 }))
        );
        assert_eq!(
            parse_client_command(
                "{\"type\":\"command\",\"action\":{\"type\":\"soundboard\",\"pad_id\":\"whip\"}}"
            ),
            Ok(ClientCommand::Action(HardwareAction::Soundboard {
                pad_id: "whip".into()
            }))
        );
    }

    #[test]
    fn rejects_malformed_and_unknown_commands() {
        assert!(parse_client_command("not json").unwrap_err().contains("invalid json"));
        assert!(parse_client_command("{\"action\":\"take\"}").unwrap_err().contains("missing message type"));
        assert!(parse_client_command("{\"type\":\"command\"}").unwrap_err().contains("missing command action"));
        assert!(parse_client_command("{\"type\":\"command\",\"action\":\"warp\"}").unwrap_err().contains("unknown action"));
        assert!(parse_client_command("{\"type\":\"command\",\"action\":\"preview_match\"}").unwrap_err().contains("index"));
        assert!(parse_client_command("{\"type\":\"command\",\"action\":\"soundboard\"}").unwrap_err().contains("pad_id"));
        assert!(parse_client_command("{\"type\":\"command\",\"action\":42}").unwrap_err().contains("string or object"));
        assert!(parse_client_command("{\"type\":\"zap\"}").unwrap_err().contains("unknown message type"));
        assert!(parse_client_command("{\"type\":\"command\",\"action\":{\"type\":\"unknown\"}}").unwrap_err().contains("invalid action"));
    }

    #[test]
    fn state_message_serializes_flat_fields() {
        let state = CompanionState {
            program: Some(0),
            preview: Some(1),
            panic: false,
            heat: vec![45, 70],
            matches: vec!["OBSIDIAN vs APEX NOVA".into()],
        };
        let json = serde_json::to_value(CompanionServerMessage::state(&state)).unwrap();
        assert_eq!(json["type"], "state");
        assert_eq!(json["program"], 0);
        assert_eq!(json["preview"], 1);
        assert_eq!(json["panic"], false);
        assert_eq!(json["heat"], serde_json::json!([45, 70]));
        assert_eq!(json["matches"][0], "OBSIDIAN vs APEX NOVA");
    }
}
