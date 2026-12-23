//! Valve CS2 Game State Integration (GSI) adapter.
//!
//! The adapter runs a small Axum HTTP receiver (POST `/gsi`) that accepts the
//! JSON GSI payload CS2 posts to `http://127.0.0.1:49701/gsi`. It maps round
//! wins to the canonical score, 12-12 to overtime count-up, and `gameover` to
//! `POST_MATCH`. Roster Lock names always override GSI team names.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use cast_schema::{
    AdapterHealth, BroadcastEvent, BroadcastEventKind, ClockPhase, ClockStateMachine, GameKind,
    MatchState, PlayerTelemetry, RosterLockManifest, Side,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::adapter::{AdapterError, AdapterMessage, GameAdapter};
use crate::common::{
    apply_roster, apply_unlocked_team_name, default_teams, events_for_transitions, health_change,
    mutate_clock, parse_side, wall_clock_ms,
};

const ADAPTER_NAME: &str = "cs2-gsi";

/// Configuration for [`Cs2GsiAdapter`].
#[derive(Debug, Clone)]
pub struct Cs2GsiConfig {
    pub match_id: String,
    /// Local address the GSI HTTP receiver binds to.
    pub bind_addr: String,
    pub source: String,
    pub roster_lock: Option<RosterLockManifest>,
    /// Per-round regulation clock in seconds (CS2 standard: 115).
    pub regulation_seconds: u32,
    pub stale_after_ms: i64,
}

impl Default for Cs2GsiConfig {
    fn default() -> Self {
        Self {
            match_id: "cs2-match-1".to_string(),
            bind_addr: crate::CS2_GSI_DEFAULT_BIND.to_string(),
            source: "srt://observer-03".to_string(),
            roster_lock: None,
            regulation_seconds: 115,
            stale_after_ms: 3_000,
        }
    }
}

impl Cs2GsiConfig {
    pub fn with_roster_lock(mut self, lock: RosterLockManifest) -> Self {
        self.roster_lock = Some(lock);
        self
    }

    pub fn with_bind_addr(mut self, addr: impl Into<String>) -> Self {
        self.bind_addr = addr.into();
        self
    }
}

struct Cs2Inner {
    config: Cs2GsiConfig,
    state: MatchState,
    clock: ClockStateMachine,
    health: AdapterHealth,
    last_round: Option<u64>,
    last_scores: (u16, u16),
    in_overtime: bool,
}

impl Cs2Inner {
    fn new(config: Cs2GsiConfig) -> Self {
        let (blue, orange) = default_teams(&config.match_id, config.roster_lock.as_ref());
        let best_of = config.roster_lock.as_ref().map(|l| l.best_of).unwrap_or(3);
        let mut state = MatchState::new(
            config.match_id.clone(),
            GameKind::Cs2,
            config.source.clone(),
            blue,
            orange,
            best_of,
            config.regulation_seconds,
            0,
        );
        if let Some(lock) = &config.roster_lock {
            let _ = apply_roster(&mut state, lock);
        }
        let clock = ClockStateMachine::from_state(state.clock.clone());
        let health = state.adapter_health;
        Self {
            config,
            state,
            clock,
            health,
            last_round: None,
            last_scores: (0, 0),
            in_overtime: false,
        }
    }

    fn sync_clock(&mut self) {
        self.state.clock = self.clock.state().clone();
    }

    fn advance_clock(&mut self, now_ms: i64) -> (Vec<BroadcastEvent>, bool) {
        let before = self.clock.state().clone();
        let transitions = self
            .clock
            .tick(now_ms, self.state.blue_score, self.state.orange_score);
        if *self.clock.state() == before && transitions.is_empty() {
            return (Vec::new(), false);
        }
        self.sync_clock();
        let events = events_for_transitions(&self.state, &transitions, now_ms);
        self.state.updated_at_ms = now_ms;
        self.state.recompute_heat();
        (events, true)
    }

    fn tick(&mut self, now_ms: i64) -> Vec<AdapterMessage> {
        let mut out = Vec::new();
        self.state.check_stale(now_ms, self.config.stale_after_ms);
        if let Some(msg) = health_change(ADAPTER_NAME, &mut self.health, self.state.adapter_health) {
            out.push(msg);
        }
        let (events, clock_changed) = self.advance_clock(now_ms);
        out.extend(events.into_iter().map(AdapterMessage::Event));
        if clock_changed {
            out.push(AdapterMessage::state(&self.state));
        }
        out
    }

    fn handle_payload(&mut self, payload: &str, now_ms: i64) -> Result<Vec<AdapterMessage>, AdapterError> {
        let value: Value = serde_json::from_str(payload)
            .map_err(|e| AdapterError::InvalidPayload(e.to_string()))?;
        let map = value
            .get("map")
            .ok_or_else(|| AdapterError::InvalidPayload("CS2 GSI payload is missing `map`".into()))?;

        let mut out = Vec::new();
        self.state.record_telemetry(now_ms);
        if let Some(msg) = health_change(ADAPTER_NAME, &mut self.health, self.state.adapter_health) {
            out.push(msg);
        }
        let (tick_events, _) = self.advance_clock(now_ms);
        out.extend(tick_events.into_iter().map(AdapterMessage::Event));

        let mut events: Vec<BroadcastEvent> = Vec::new();
        let mut changed = false;

        let team_ct = map.get("team_ct");
        let team_t = map.get("team_t");
        let ct_score = team_ct
            .and_then(|t| t.get("score"))
            .and_then(Value::as_u64)
            .map(|s| s.min(u16::MAX as u64) as u16);
        let t_score = team_t
            .and_then(|t| t.get("score"))
            .and_then(Value::as_u64)
            .map(|s| s.min(u16::MAX as u64) as u16);
        if let Some(score) = ct_score {
            self.state.blue_score = score;
        }
        if let Some(score) = t_score {
            self.state.orange_score = score;
        }

        // Locked roster names always win. Otherwise accept the in-game name.
        apply_unlocked_team_name(
            &mut self.state,
            Side::Blue,
            team_ct.and_then(|t| t.get("name")).and_then(Value::as_str),
        );
        apply_unlocked_team_name(
            &mut self.state,
            Side::Orange,
            team_t.and_then(|t| t.get("name")).and_then(Value::as_str),
        );

        let phase = map
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or("live")
            .trim()
            .to_ascii_lowercase();
        let round = map.get("round").and_then(Value::as_u64);

        if let Some(players) = value
            .get("allplayers")
            .or_else(|| map.get("allplayers"))
            .and_then(Value::as_object)
        {
            self.state.players = parse_allplayers(players);
            changed = true;
        }

        let new_scores = (self.state.blue_score, self.state.orange_score);
        let scores_changed = new_scores != self.last_scores;

        // Score deltas become RoundEnd events.
        if scores_changed {
            let blue_delta = new_scores.0.saturating_sub(self.last_scores.0);
            let orange_delta = new_scores.1.saturating_sub(self.last_scores.1);
            let winner = match blue_delta.cmp(&orange_delta) {
                std::cmp::Ordering::Greater => Some(Side::Blue),
                std::cmp::Ordering::Less => Some(Side::Orange),
                std::cmp::Ordering::Equal => None,
            };
            if let Some(side) = winner {
                events.push(
                    BroadcastEvent::new(
                        self.state.match_id.clone(),
                        BroadcastEventKind::RoundEnd,
                        now_ms,
                    )
                    .with_side(side)
                    .with_description(format!(
                        "Round won by {} — {} {}:{} {}",
                        self.state.team(side).name,
                        self.state.blue.name,
                        self.state.blue_score,
                        self.state.orange_score,
                        self.state.orange.name
                    ))
                    .with_payload(json!({
                        "blue_score": self.state.blue_score,
                        "orange_score": self.state.orange_score,
                        "map": map.get("name").and_then(Value::as_str),
                        "round": round,
                    })),
                );
                changed = true;
            }
        }

        match phase.as_str() {
            "warmup" | "warmup2" | "knife" => {
                // Fresh warmup means a new map / match.
                if self.clock.phase() != ClockPhase::PreMatch
                    || self.state.blue_score != 0
                    || self.state.orange_score != 0
                {
                    mutate_clock(&mut self.clock, |cs| {
                        cs.phase = ClockPhase::PreMatch;
                        cs.remaining_ms = cs.regulation_length_ms;
                        cs.overtime_elapsed_ms = 0;
                        cs.countdown_ms = 0;
                        cs.paused_from = None;
                        cs.manual_override = false;
                        cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                    });
                    self.sync_clock();
                    self.in_overtime = false;
                    self.last_round = None;
                    self.last_scores = (0, 0);
                    changed = true;
                }
            }
            "live" | "freezetime" => {
                let tied_12 = new_scores.0 == 12 && new_scores.1 == 12;
                if tied_12 && !self.in_overtime {
                    self.in_overtime = true;
                    mutate_clock(&mut self.clock, |cs| {
                        cs.phase = ClockPhase::OvertimeCountUp;
                        cs.remaining_ms = 0;
                        cs.overtime_elapsed_ms = 0;
                        cs.paused_from = None;
                        cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                    });
                    self.sync_clock();
                    events.push(
                        BroadcastEvent::new(
                            self.state.match_id.clone(),
                            BroadcastEventKind::OvertimeStart,
                            now_ms,
                        )
                        .with_description("12-12 — CS2 overtime started")
                        .with_replay_tag(true),
                    );
                    changed = true;
                } else if !self.in_overtime
                    && (self.clock.phase() != ClockPhase::Regulation || self.last_round != round)
                {
                    self.clock
                        .reset_regulation(now_ms, Some(self.config.regulation_seconds));
                    self.sync_clock();
                    changed = true;
                }
            }
            "intermission" | "halftime" => {
                if self.clock.phase() != ClockPhase::Intermission {
                    self.clock.start_intermission(now_ms);
                    self.sync_clock();
                    changed = true;
                }
            }
            "gameover" | "game_over" | "over" => {
                if self.clock.phase() != ClockPhase::PostMatch {
                    let transitions = self.clock.finish(now_ms);
                    self.sync_clock();
                    events.extend(events_for_transitions(&self.state, &transitions, now_ms));
                    changed = true;
                }
            }
            _ => {}
        }

        self.last_scores = new_scores;
        if let Some(r) = round {
            self.last_round = Some(r);
        }

        if changed || !events.is_empty() {
            self.state.updated_at_ms = now_ms;
            self.state.recompute_heat();
        }
        out.extend(events.into_iter().map(AdapterMessage::Event));
        if changed {
            out.push(AdapterMessage::state(&self.state));
        }
        Ok(out)
    }
}

fn parse_allplayers(players: &serde_json::Map<String, Value>) -> Vec<PlayerTelemetry> {
    let mut out = Vec::new();
    for (key, player) in players {
        let name = player
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(key.as_str());
        let side = player
            .get("team")
            .and_then(Value::as_str)
            .and_then(parse_side)
            .unwrap_or(Side::Blue);
        let stats = player.get("match_stats");
        let kills = stats
            .and_then(|s| s.get("kills"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let assists = stats
            .and_then(|s| s.get("assists"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mvps = stats
            .and_then(|s| s.get("mvps"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut entry = PlayerTelemetry::new(name, side);
        entry.score = kills as u32;
        entry.goals = kills as u32;
        entry.assists = assists as u32;
        entry.saves = mvps as u32;
        out.push(entry);
    }
    out
}

#[derive(Clone)]
struct HandlerState {
    inner: Arc<Mutex<Cs2Inner>>,
    tx: mpsc::Sender<AdapterMessage>,
}

async fn gsi_handler(State(hs): State<HandlerState>, body: String) -> (StatusCode, Json<Value>) {
    let result = match hs.inner.lock() {
        Ok(mut inner) => inner.handle_payload(&body, wall_clock_ms()),
        Err(_) => Err(AdapterError::InvalidPayload("cs2 state lock poisoned".into())),
    };
    match result {
        Ok(messages) => {
            for message in messages {
                if hs.tx.send(message).await.is_err() {
                    break;
                }
            }
            (StatusCode::OK, Json(json!({ "ok": true })))
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

/// CS2 Game State Integration adapter. Cheap to clone (shared inner state).
#[derive(Clone)]
pub struct Cs2GsiAdapter {
    inner: Arc<Mutex<Cs2Inner>>,
}

impl Cs2GsiAdapter {
    pub fn new(config: Cs2GsiConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Cs2Inner::new(config))),
        }
    }

    /// Snapshot of the current canonical state.
    pub fn snapshot(&self) -> Result<MatchState, AdapterError> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| AdapterError::InvalidPayload("cs2 state lock poisoned".into()))?;
        Ok(inner.state.clone())
    }

    /// Feed one GSI JSON payload at a controlled timestamp.
    pub fn handle_payload(
        &mut self,
        payload: &str,
        now_ms: i64,
    ) -> Result<Vec<AdapterMessage>, AdapterError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| AdapterError::InvalidPayload("cs2 state lock poisoned".into()))?;
        inner.handle_payload(payload, now_ms)
    }

    /// Periodic tick: advances the per-round clock and checks the heartbeat.
    pub fn tick(&mut self, now_ms: i64) -> Vec<AdapterMessage> {
        match self.inner.lock() {
            Ok(mut inner) => inner.tick(now_ms),
            Err(_) => Vec::new(),
        }
    }

    /// Serve the GSI receiver on an already-bound listener (used by tests).
    pub async fn run_on(
        &self,
        listener: tokio::net::TcpListener,
        tx: mpsc::Sender<AdapterMessage>,
    ) -> Result<(), AdapterError> {
        let state = HandlerState {
            inner: self.inner.clone(),
            tx: tx.clone(),
        };
        let router = Router::new()
            .route("/gsi", post(gsi_handler))
            .with_state(state);
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = tx.closed().await;
            })
            .await
            .map_err(|e| AdapterError::Transport(e.to_string()))
    }
}

#[async_trait]
impl GameAdapter for Cs2GsiAdapter {
    fn name(&self) -> &str {
        ADAPTER_NAME
    }

    fn health(&self) -> AdapterHealth {
        self.inner
            .lock()
            .map(|inner| inner.state.adapter_health)
            .unwrap_or(AdapterHealth::Disconnected)
    }

    async fn run(&mut self, tx: mpsc::Sender<AdapterMessage>) -> Result<(), AdapterError> {
        let bind_addr = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| AdapterError::InvalidPayload("cs2 state lock poisoned".into()))?;
            inner.config.bind_addr.clone()
        };
        let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
        self.run_on(listener, tx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gsi(ct: u16, t: u16, round: u64, phase: &str) -> String {
        json!({
            "map": {
                "name": "de_mirage",
                "round": round,
                "phase": phase,
                "team_ct": {"score": ct, "name": "lobby_ct_123"},
                "team_t": {"score": t, "name": "lobby_t_456"}
            },
            "allplayers": {
                "76561198000000001": {"name": "Vex", "team": "CT", "match_stats": {"kills": 18, "assists": 4}},
                "76561198000000002": {"name": "Kilo", "team": "T", "match_stats": {"kills": 15, "assists": 2}}
            }
        })
        .to_string()
    }

    #[test]
    fn warmup_live_and_gameover_flow() {
        let mut adapter = Cs2GsiAdapter::new(Cs2GsiConfig::default());
        adapter.handle_payload(&gsi(0, 0, 0, "warmup"), 0).unwrap();
        assert_eq!(adapter.snapshot().unwrap().clock.phase, ClockPhase::PreMatch);
        adapter.handle_payload(&gsi(11, 11, 23, "live"), 1_000).unwrap();
        let state = adapter.snapshot().unwrap();
        assert_eq!(state.clock.phase, ClockPhase::Regulation);
        assert_eq!(state.blue_score, 11);
        assert_eq!(state.players.len(), 2);

        let msgs = adapter.handle_payload(&gsi(13, 11, 26, "gameover"), 2_000).unwrap();
        assert_eq!(adapter.snapshot().unwrap().clock.phase, ClockPhase::PostMatch);
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::MatchEnd
        )));
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::RoundEnd
        )));
    }

    #[test]
    fn twelve_twelve_enters_overtime_count_up() {
        let mut adapter = Cs2GsiAdapter::new(Cs2GsiConfig::default());
        adapter.handle_payload(&gsi(11, 11, 23, "live"), 0).unwrap();
        adapter.handle_payload(&gsi(12, 11, 24, "live"), 1_000).unwrap();
        let msgs = adapter.handle_payload(&gsi(12, 12, 25, "live"), 2_000).unwrap();
        let state = adapter.snapshot().unwrap();
        assert_eq!(state.clock.phase, ClockPhase::OvertimeCountUp);
        assert_eq!(state.clock.remaining_ms, 0);
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::OvertimeStart
        )));
        // Further live payloads keep overtime (no round-clock reset).
        adapter.handle_payload(&gsi(13, 12, 26, "live"), 3_000).unwrap();
        assert_eq!(
            adapter.snapshot().unwrap().clock.phase,
            ClockPhase::OvertimeCountUp
        );
    }

    #[test]
    fn roster_lock_overrides_gsi_team_names() {
        let lock = RosterLockManifest::new(
            "league-1",
            "season-1",
            "cs2-match-1",
            cast_schema::TeamIdentity::new("t1", "Kinetic", "KIN", "#38BDF8", "#0C0C0F"),
            cast_schema::TeamIdentity::new("t2", "Frostbite", "FRB", "#FF8A3D", "#0C0C0F"),
            3,
            0,
        );
        let mut adapter = Cs2GsiAdapter::new(Cs2GsiConfig::default().with_roster_lock(lock));
        adapter.handle_payload(&gsi(5, 3, 8, "live"), 1_000).unwrap();
        let state = adapter.snapshot().unwrap();
        assert_eq!(state.blue.name, "Kinetic");
        assert_eq!(state.orange.name, "Frostbite");
        assert!(state.roster_locked);
    }

    #[test]
    fn invalid_payload_is_rejected() {
        let mut adapter = Cs2GsiAdapter::new(Cs2GsiConfig::default());
        assert!(adapter.handle_payload("{}", 0).is_err());
        assert!(adapter.handle_payload("not json", 0).is_err());
    }
}
