//! Hardware layer errors.

/// Errors from decks, MIDI, the Companion bridge and device drivers.
#[derive(Debug, thiserror::Error)]
pub enum HardwareError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("websocket error: {0}")]
    WebSocket(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("device error: {0}")]
    Device(String),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
}
