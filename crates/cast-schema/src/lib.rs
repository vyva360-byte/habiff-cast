//! # cast-schema
//!
//! Canonical match schema for HABIFF CAST. Every game adapter, overlay, cloud
//! sync message and Rust subsystem speaks this schema.
//!
//! Broadcast safety rules enforced here:
//! - Roster Lock (`RosterLockManifest`) overrides dirty in-game lobby strings.
//! - Deterministic clock / overtime FSM (`ClockStateMachine`) never sticks at 0:00.
//! - Stale-heartbeat protection preserves score and unlocks manual control.
//! - Heat Score is a 0-100 ranking signal only. It never cuts Program.

pub mod clock;
pub mod db;
pub mod events;
pub mod heat;
pub mod license;
pub mod roster;
pub mod types;

pub use clock::{ClockPhase, ClockState, ClockStateMachine, ClockTransition};
pub use db::{
    CastDb, DbError, LicenseTokenRecord, ProfileSnapshot, ReplayClipRecord, ReplayOutboxRecord, ReplayOutboxStatus,
    ReplayOutboxStore, SoundboardPadRecord, VdoRoomRecord,
};
pub use events::{BroadcastEvent, BroadcastEventKind, EventBus};
pub use heat::{compute_heat, heat_level, HeatLevel, RedZoneHeatScore};
pub use license::{
    sign_claims, verify_license_token, verify_license_token_with_key, LicenseClaims,
    LicenseError, LicenseTier, TierLimits,
};
pub use types::{
    wins_needed, AdapterHealth, GameKind, MatchState, PlayerTelemetry, RosterLockManifest, Side,
    TeamIdentity,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Root document used to export the canonical JSON schema.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CanonicalSchema {
    pub match_state: types::MatchState,
    pub roster_lock: types::RosterLockManifest,
    pub broadcast_event: events::BroadcastEvent,
    pub clock_state: clock::ClockState,
    pub license_claims: license::LicenseClaims,
}

/// JSON Schema for the full canonical match contract.
pub fn canonical_schema_json() -> String {
    let schema = schemars::schema_for!(CanonicalSchema);
    serde_json::to_string_pretty(&schema).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use crate::clock::ClockPhase;

    #[test]
    fn canonical_schema_contains_all_roots() {
        let schema = canonical_schema_json();
        assert!(schema.contains("MatchState"));
        assert!(schema.contains("RosterLockManifest"));
        assert!(schema.contains("BroadcastEvent"));
        assert!(schema.contains("ClockState"));
        assert!(schema.contains("LicenseClaims"));
    }

    #[test]
    fn clock_phase_uses_blueprint_names() {
        let phase = ClockPhase::OvertimeCountUp;
        let json = serde_json::to_string(&phase).unwrap();
        assert_eq!(json, "\"OVERTIME_COUNTUP\"");
        let back: ClockPhase = serde_json::from_str(&json).unwrap();
        assert_eq!(back, phase);
    }
}

