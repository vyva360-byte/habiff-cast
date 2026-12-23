//! # cast-adapters
//!
//! Game telemetry adapters for HABIFF CAST. Every adapter normalizes its game
//! into the canonical `MatchState` / `BroadcastEvent` schema from
//! `cast-schema`.
//!
//! Broadcast safety rules enforced by every adapter:
//! - Roster Lock always wins over raw in-game lobby strings.
//! - Stale telemetry (> 3s) marks the adapter `Degraded`, preserves the score
//!   and unlocks manual producer control. Overlays are never blanked.
//! - Adapters never cut OBS Program. They only publish state and events.

pub mod adapter;
pub mod common;
pub mod cs2;
pub mod lol;
pub mod manual;
pub mod sos;
pub mod webhook;

pub use adapter::{backoff_ms, AdapterError, AdapterMessage, GameAdapter};
pub use cs2::{Cs2GsiAdapter, Cs2GsiConfig};
pub use lol::{HttpLolDataSource, LolConfig, LolDataSource, LolLiveAdapter};
pub use manual::{ManualCommand, ManualConfig, UniversalManualAdapter};
pub use sos::{RocketLeagueSosAdapter, SosConfig};
pub use webhook::{GenericWebhookAdapter, WebhookConfig};

/// Rocket League BakkesMod SOS observer feed on the local machine.
pub const SOS_DEFAULT_URL: &str = "ws://127.0.0.1:49122";
/// Valve CS2 Game State Integration receiver address.
pub const CS2_GSI_DEFAULT_BIND: &str = "127.0.0.1:49701";
/// League of Legends Live Client Data API endpoint.
pub const LOL_LIVE_CLIENT_URL: &str = "https://127.0.0.1:2999/liveclientdata/allgamedata";
