//! Errors returned by the OBS bridge.

use thiserror::Error;

/// Errors from the OBS control layer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ObsError {
    #[error("OBS transport error: {0}")]
    Transport(String),

    /// Telemetry is never allowed to switch OBS Program. Only a producer
    /// Preview -> Take action may cut.
    #[error("manual producer cut required: telemetry must never switch OBS Program")]
    ManualTakeRequired,

    #[error("precheck failed: {0}")]
    PrecheckFailed(String),

    #[error("global audio guard violation: {0}")]
    AudioGuardViolation(String),

    #[error("reconnect failed after {attempts} attempt(s): {last_error}")]
    ReconnectFailed { attempts: u32, last_error: String },

    #[error("timed out waiting for OBS ReplayBufferSaved receipt after {timeout_ms} ms")]
    ReplayReceiptTimeout { timeout_ms: u64 },

    #[error("OBS replay save receipt unavailable: {0}")]
    ReplayReceipt(String),
}
