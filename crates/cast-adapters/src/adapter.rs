//! Common adapter contract and message types.

use async_trait::async_trait;
use cast_schema::{AdapterHealth, BroadcastEvent, MatchState};
use tokio::sync::mpsc;

/// Everything an adapter publishes to the Rust core.
#[derive(Debug, Clone)]
pub enum AdapterMessage {
    /// Full canonical match snapshot.
    State(Box<MatchState>),
    /// A single event on the broadcast timeline.
    Event(BroadcastEvent),
    /// Adapter health changed (Healthy / Degraded / Disconnected / ManualOverride).
    Health { adapter: String, health: AdapterHealth },
}

impl AdapterMessage {
    /// Build a `State` message from a borrowed state.
    pub fn state(state: &MatchState) -> Self {
        AdapterMessage::State(Box::new(state.clone()))
    }

    /// Build a `Health` message.
    pub fn health(adapter: impl Into<String>, health: AdapterHealth) -> Self {
        AdapterMessage::Health {
            adapter: adapter.into(),
            health,
        }
    }
}

/// Adapter failures.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("websocket error: {0}")]
    WebSocket(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("invalid payload: {0}")]
    InvalidPayload(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("output channel closed")]
    ChannelClosed,
}

/// Async telemetry adapter. `run` keeps running until the output channel is
/// closed or a fatal error occurs. Transient network errors are retried.
#[async_trait]
pub trait GameAdapter: Send + Sync {
    fn name(&self) -> &str;
    fn health(&self) -> AdapterHealth;
    async fn run(&mut self, tx: mpsc::Sender<AdapterMessage>) -> Result<(), AdapterError>;
}

/// Send every message in order; stops with `ChannelClosed` if the receiver is gone.
pub async fn send_all(
    tx: &mpsc::Sender<AdapterMessage>,
    messages: Vec<AdapterMessage>,
) -> Result<(), AdapterError> {
    for message in messages {
        tx.send(message).await.map_err(|_| AdapterError::ChannelClosed)?;
    }
    Ok(())
}

/// Exponential reconnect backoff: base, 2x, 4x ... capped at `max_ms`.
pub fn backoff_ms(attempt: u32, base_ms: u64, max_ms: u64) -> u64 {
    let factor = 1u64 << attempt.min(16);
    base_ms.saturating_mul(factor).min(max_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(backoff_ms(0, 250, 5_000), 250);
        assert_eq!(backoff_ms(1, 250, 5_000), 500);
        assert_eq!(backoff_ms(2, 250, 5_000), 1_000);
        assert_eq!(backoff_ms(3, 250, 5_000), 2_000);
        assert_eq!(backoff_ms(4, 250, 5_000), 4_000);
        assert_eq!(backoff_ms(5, 250, 5_000), 5_000);
        assert_eq!(backoff_ms(60, 250, 5_000), 5_000);
    }
}
