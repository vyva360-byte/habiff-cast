//! Shared helpers used by every adapter.

use cast_schema::{
    AdapterHealth, BroadcastEvent, BroadcastEventKind, ClockState, ClockStateMachine,
    ClockTransition, ClockPhase, MatchState, PlayerTelemetry, RosterLockManifest, Side, TeamIdentity,
};
use serde_json::{json, Value};

use crate::adapter::{AdapterError, AdapterMessage};

/// Wall-clock Unix milliseconds.
pub fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Parse a side name. Accepts `blue`/`orange` and game-specific aliases.
pub fn parse_side(value: &str) -> Option<Side> {
    match value.trim().to_ascii_lowercase().as_str() {
        "blue" | "ct" | "order" | "b" => Some(Side::Blue),
        "orange" | "t" | "chaos" | "o" => Some(Side::Orange),
        _ => None,
    }
}

/// Placeholder teams when no Roster Lock is configured yet.
pub fn default_teams(match_id: &str, lock: Option<&RosterLockManifest>) -> (TeamIdentity, TeamIdentity) {
    match lock {
        Some(manifest) => (manifest.blue.clone(), manifest.orange.clone()),
        None => (
            TeamIdentity::new(
                format!("{match_id}-blue"),
                "Blue Squad",
                "BLU",
                "#38BDF8",
                "#0C0C0F",
            ),
            TeamIdentity::new(
                format!("{match_id}-orange"),
                "Orange Squad",
                "ORG",
                "#FF8A3D",
                "#0C0C0F",
            ),
        ),
    }
}

/// True for a valid 16:9 ASCII hex color.
pub fn normalize_boost(value: Option<u64>) -> Option<u8> {
    value.map(|b| b.min(100) as u8)
}

/// Parse one player record from a JSON object (`name`, `side`, stats, boost).
pub fn player_from_value(value: &Value) -> Option<PlayerTelemetry> {
    let name = value.get("name").and_then(Value::as_str)?.trim();
    if name.is_empty() {
        return None;
    }
    let side = value
        .get("side")
        .and_then(Value::as_str)
        .and_then(parse_side)
        .unwrap_or(Side::Blue);
    let mut player = PlayerTelemetry::new(name, side);
    player.score = value.get("score").and_then(Value::as_u64).unwrap_or(0) as u32;
    player.goals = value.get("goals").and_then(Value::as_u64).unwrap_or(0) as u32;
    player.assists = value.get("assists").and_then(Value::as_u64).unwrap_or(0) as u32;
    player.saves = value.get("saves").and_then(Value::as_u64).unwrap_or(0) as u32;
    player.shots = value.get("shots").and_then(Value::as_u64).unwrap_or(0) as u32;
    player.demos = value.get("demos").and_then(Value::as_u64).unwrap_or(0) as u32;
    player.boost = normalize_boost(value.get("boost").and_then(Value::as_u64));
    player.is_supersonic = value
        .get("is_supersonic")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(player.normalized())
}

/// Parse an array of player records, dropping invalid entries.
pub fn players_from_array(items: &[Value]) -> Vec<PlayerTelemetry> {
    items.iter().filter_map(player_from_value).collect()
}

/// Apply a roster lock to a state, mapping schema errors to adapter errors.
pub fn apply_roster(state: &mut MatchState, manifest: &RosterLockManifest) -> Result<(), AdapterError> {
    manifest
        .apply_to(state)
        .map_err(|e| AdapterError::InvalidPayload(format!("roster lock invalid: {e}")))
}

/// Move the clock state machine to an arbitrary state (telemetry-driven, not a
/// producer manual override).
pub fn mutate_clock(clock: &mut ClockStateMachine, f: impl FnOnce(&mut ClockState)) {
    let mut state = clock.state().clone();
    f(&mut state);
    *clock = ClockStateMachine::from_state(state);
}

/// Convert clock transitions into broadcast events.
pub fn events_for_transitions(
    state: &MatchState,
    transitions: &[ClockTransition],
    now_ms: i64,
) -> Vec<BroadcastEvent> {
    let mut out = Vec::new();
    for transition in transitions {
        match transition {
            ClockTransition::OvertimeStarted => out.push(
                BroadcastEvent::new(
                    state.match_id.clone(),
                    BroadcastEventKind::OvertimeStart,
                    now_ms,
                )
                .with_description("Regulation ended tied at 0:00 — overtime count-up started")
                .with_payload(json!({
                    "blue_score": state.blue_score,
                    "orange_score": state.orange_score,
                    "blue": state.blue.name,
                    "orange": state.orange.name,
                }))
                .with_replay_tag(true),
            ),
            ClockTransition::OvertimeWinner { side } => out.push(
                BroadcastEvent::new(state.match_id.clone(), BroadcastEventKind::Clutch, now_ms)
                    .with_side(*side)
                    .with_description(format!(
                        "{} wins in overtime",
                        state.team(*side).name
                    ))
                    .with_payload(json!({
                        "blue_score": state.blue_score,
                        "orange_score": state.orange_score,
                        "winner": state.team(*side).name,
                    }))
                    .with_replay_tag(true),
            ),
            ClockTransition::MatchEnded => out.push(
                BroadcastEvent::new(state.match_id.clone(), BroadcastEventKind::MatchEnd, now_ms)
                    .with_description(format!(
                        "Match ended: {} {}-{} {}",
                        state.blue.name, state.blue_score, state.orange_score, state.orange.name
                    ))
                    .with_payload(json!({
                        "blue_score": state.blue_score,
                        "orange_score": state.orange_score,
                        "phase": state.clock.phase.as_str(),
                    })),
            ),
            _ => {}
        }
    }
    out
}

/// Update a team's display name only when the roster is not locked.
pub fn apply_unlocked_team_name(state: &mut MatchState, side: Side, raw_name: Option<&str>) {
    if state.roster_locked {
        return;
    }
    if let Some(raw) = raw_name {
        let raw = raw.trim();
        if raw.is_empty() {
            return;
        }
        let resolved = state.resolve_team_name(side, Some(raw));
        match side {
            Side::Blue => state.blue.name = resolved,
            Side::Orange => state.orange.name = resolved,
        }
    }
}

/// Build a health message if the health value changed.
pub fn health_change(
    adapter: &str,
    last: &mut AdapterHealth,
    current: AdapterHealth,
) -> Option<AdapterMessage> {
    if *last == current {
        return None;
    }
    *last = current;
    Some(AdapterMessage::health(adapter, current))
}

/// Parse a canonical clock phase name.
pub fn parse_phase(value: &str) -> Option<ClockPhase> {
    match value.trim().to_ascii_uppercase().as_str() {
        "PRE_MATCH" | "PREMATCH" => Some(ClockPhase::PreMatch),
        "COUNTDOWN" => Some(ClockPhase::Countdown),
        "REGULATION" => Some(ClockPhase::Regulation),
        "OVERTIME_COUNTUP" | "OVERTIME" => Some(ClockPhase::OvertimeCountUp),
        "PAUSED" => Some(ClockPhase::Paused),
        "INTERMISSION" => Some(ClockPhase::Intermission),
        "POST_MATCH" | "POSTMATCH" | "FINAL" => Some(ClockPhase::PostMatch),
        _ => None,
    }
}

/// Parse a canonical event kind name.
pub fn parse_event_kind(value: &str) -> BroadcastEventKind {
    match value.trim().to_ascii_lowercase().as_str() {
        "match_start" => BroadcastEventKind::MatchStart,
        "kickoff" => BroadcastEventKind::Kickoff,
        "goal" => BroadcastEventKind::Goal,
        "save" => BroadcastEventKind::Save,
        "assist" => BroadcastEventKind::Assist,
        "shot" => BroadcastEventKind::Shot,
        "demo" | "demolish" => BroadcastEventKind::Demo,
        "clutch" => BroadcastEventKind::Clutch,
        "round_end" => BroadcastEventKind::RoundEnd,
        "overtime_start" => BroadcastEventKind::OvertimeStart,
        "match_end" => BroadcastEventKind::MatchEnd,
        "intermission" => BroadcastEventKind::Intermission,
        "replay_tagged" => BroadcastEventKind::ReplayTagged,
        "lower_third" => BroadcastEventKind::LowerThird,
        _ => BroadcastEventKind::Custom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_parsing_accepts_aliases() {
        assert_eq!(parse_side("blue"), Some(Side::Blue));
        assert_eq!(parse_side("CT"), Some(Side::Blue));
        assert_eq!(parse_side("Order"), Some(Side::Blue));
        assert_eq!(parse_side("orange"), Some(Side::Orange));
        assert_eq!(parse_side("T"), Some(Side::Orange));
        assert_eq!(parse_side("chaos"), Some(Side::Orange));
        assert_eq!(parse_side("purple"), None);
    }

    #[test]
    fn phase_and_event_parsing() {
        assert_eq!(parse_phase("overtime_countup"), Some(ClockPhase::OvertimeCountUp));
        assert_eq!(parse_phase("POST_MATCH"), Some(ClockPhase::PostMatch));
        assert_eq!(parse_phase("nope"), None);
        assert_eq!(parse_event_kind("Goal"), BroadcastEventKind::Goal);
        assert_eq!(parse_event_kind("demo"), BroadcastEventKind::Demo);
        assert_eq!(parse_event_kind("weird"), BroadcastEventKind::Custom);
    }

    #[test]
    fn player_parsing_clamps_boost() {
        let value = json!({"name": "Vex", "side": "blue", "boost": 250, "score": 420, "is_supersonic": true});
        let player = player_from_value(&value).unwrap();
        assert_eq!(player.name, "Vex");
        assert_eq!(player.boost, Some(100));
        assert_eq!(player.score, 420);
        assert!(player.is_supersonic);
        assert!(player_from_value(&json!({"name": "  "})).is_none());
    }
}
