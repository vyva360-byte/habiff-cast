//! League of Legends Live Client Data API adapter.
//!
//! Polls `https://127.0.0.1:2999/liveclientdata/allgamedata` (the Riot Live
//! Client API, local only, self-signed certificate) and normalizes kills,
//! players, epic monsters and game end into the canonical schema.
//!
//! LoL's game clock counts UP. The adapter represents elapsed game time in the
//! `OVERTIME_COUNTUP` phase (displayed as `+mm:ss`) so the shared overlay clock
//! renderer needs no special case.

use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use cast_schema::{
    AdapterHealth, BroadcastEvent, BroadcastEventKind, ClockPhase, ClockStateMachine, GameKind,
    MatchState, PlayerTelemetry, RosterLockManifest, Side,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::adapter::{send_all, AdapterError, AdapterMessage, GameAdapter};
use crate::common::{
    apply_roster, default_teams, events_for_transitions, health_change, mutate_clock, parse_side,
    wall_clock_ms,
};

const ADAPTER_NAME: &str = "lol-live";

/// Configuration for [`LolLiveAdapter`].
#[derive(Debug, Clone)]
pub struct LolConfig {
    pub match_id: String,
    pub source: String,
    /// Live Client Data endpoint.
    pub url: String,
    pub roster_lock: Option<RosterLockManifest>,
    pub poll_interval_ms: u64,
    pub stale_after_ms: i64,
}

impl Default for LolConfig {
    fn default() -> Self {
        Self {
            match_id: "lol-match-1".to_string(),
            source: "srt://observer-04".to_string(),
            url: crate::LOL_LIVE_CLIENT_URL.to_string(),
            roster_lock: None,
            poll_interval_ms: 1_000,
            stale_after_ms: 3_000,
        }
    }
}

impl LolConfig {
    pub fn with_roster_lock(mut self, lock: RosterLockManifest) -> Self {
        self.roster_lock = Some(lock);
        self
    }
}

/// Injectable data source so the adapter can be tested without a running game.
#[async_trait]
pub trait LolDataSource: Send + Sync {
    async fn fetch_allgamedata(&self) -> Result<Value, AdapterError>;
}

/// HTTP poller for the local Riot Live Client Data API.
pub struct HttpLolDataSource {
    url: String,
    client: reqwest::Client,
}

impl HttpLolDataSource {
    pub fn new(url: impl Into<String>) -> Result<Self, AdapterError> {
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_millis(1_500))
            .build()
            .map_err(|e| AdapterError::Transport(e.to_string()))?;
        Ok(Self {
            url: url.into(),
            client,
        })
    }
}

#[async_trait]
impl LolDataSource for HttpLolDataSource {
    async fn fetch_allgamedata(&self) -> Result<Value, AdapterError> {
        let response = self
            .client
            .get(&self.url)
            .send()
            .await
            .map_err(|e| AdapterError::Transport(e.to_string()))?;
        if !response.status().is_success() {
            return Err(AdapterError::Transport(format!(
                "LoL Live Client API returned HTTP {}",
                response.status()
            )));
        }
        response
            .json::<Value>()
            .await
            .map_err(|e| AdapterError::InvalidPayload(e.to_string()))
    }
}

/// League of Legends Live Client adapter.
pub struct LolLiveAdapter {
    config: LolConfig,
    state: MatchState,
    clock: ClockStateMachine,
    health: AdapterHealth,
    source: Box<dyn LolDataSource>,
    seen_events: HashSet<u64>,
}

impl LolLiveAdapter {
    /// Build an adapter that polls the configured URL over HTTP.
    pub fn new(config: LolConfig) -> Result<Self, AdapterError> {
        let source = Box::new(HttpLolDataSource::new(config.url.clone())?);
        Ok(Self::with_source(config, source))
    }

    /// Build an adapter with a custom data source (tests, replays).
    pub fn with_source(config: LolConfig, source: Box<dyn LolDataSource>) -> Self {
        let (blue, orange) = default_teams(&config.match_id, config.roster_lock.as_ref());
        let best_of = config.roster_lock.as_ref().map(|l| l.best_of).unwrap_or(3);
        let mut state = MatchState::new(
            config.match_id.clone(),
            GameKind::Lol,
            config.source.clone(),
            blue,
            orange,
            best_of,
            1_500,
            0,
        );
        if let Some(lock) = &config.roster_lock {
            let _ = apply_roster(&mut state, lock);
        }
        let clock = ClockStateMachine::from_state(state.clock.clone());
        // Last reported health. The first successful poll reports Healthy.
        let health = AdapterHealth::Disconnected;
        Self {
            config,
            state,
            clock,
            health,
            source,
            seen_events: HashSet::new(),
        }
    }

    pub fn state(&self) -> &MatchState {
        &self.state
    }

    pub fn config(&self) -> &LolConfig {
        &self.config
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

    /// Periodic tick: advances the count-up clock and checks the heartbeat.
    pub fn tick(&mut self, now_ms: i64) -> Vec<AdapterMessage> {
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

    /// Normalize one `allgamedata` payload at a controlled timestamp.
    pub fn handle_payload(&mut self, payload: &Value, now_ms: i64) -> Vec<AdapterMessage> {
        let mut out = Vec::new();
        self.state.record_telemetry(now_ms);
        if let Some(msg) = health_change(ADAPTER_NAME, &mut self.health, self.state.adapter_health) {
            out.push(msg);
        }
        let (tick_events, _) = self.advance_clock(now_ms);
        out.extend(tick_events.into_iter().map(AdapterMessage::Event));

        let mut events: Vec<BroadcastEvent> = Vec::new();
        let mut changed = false;

        let game_data = payload.get("gameData");
        let game_time = game_data
            .and_then(|g| g.get("gameTime"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0);

        let mut score_from_players: Option<(u16, u16)> = None;
        if let Some(players) = payload.get("allPlayers").and_then(Value::as_array) {
            let mut blue_kills: u16 = 0;
            let mut orange_kills: u16 = 0;
            let mut list = Vec::new();
            for player in players {
                let side = player
                    .get("team")
                    .and_then(Value::as_str)
                    .and_then(parse_side)
                    .unwrap_or(Side::Blue);
                let name = player
                    .get("championName")
                    .and_then(Value::as_str)
                    .or_else(|| player.get("riotIdGameName").and_then(Value::as_str))
                    .or_else(|| player.get("summonerName").and_then(Value::as_str))
                    .unwrap_or("Unknown");
                let scores = player.get("scores");
                let kills = scores
                    .and_then(|s| s.get("kills"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let assists = scores
                    .and_then(|s| s.get("assists"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                match side {
                    Side::Blue => blue_kills = blue_kills.saturating_add(kills as u16),
                    Side::Orange => orange_kills = orange_kills.saturating_add(kills as u16),
                }
                let mut entry = PlayerTelemetry::new(name, side);
                entry.score = kills as u32;
                entry.goals = kills as u32;
                entry.assists = assists as u32;
                list.push(entry);
            }
            score_from_players = Some((blue_kills, orange_kills));
            self.state.players = list;
            changed = true;
        }
        if let Some((blue, orange)) = score_from_players {
            self.state.blue_score = blue;
            self.state.orange_score = orange;
        }

        // Epic monsters are clutch moments. GameEnd closes the match.
        let mut game_end_winner: Option<String> = None;
        if let Some(events_arr) = payload.get("events").and_then(Value::as_array) {
            for ev in events_arr {
                let id = ev.get("EventID").and_then(Value::as_u64).unwrap_or(0);
                let name = ev.get("EventName").and_then(Value::as_str).unwrap_or("");
                let lower = name.to_ascii_lowercase();
                if lower == "gameend" || lower == "game_end" {
                    game_end_winner = Some(
                        ev.get("WinningTeam")
                            .and_then(Value::as_str)
                            .unwrap_or("Unknown")
                            .to_string(),
                    );
                    continue;
                }
                let first_seen = self.seen_events.insert(id);
                if first_seen && (lower.contains("dragon") || lower.contains("baron")) {
                    let killer = ev
                        .get("KillerName")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown");
                    events.push(
                        BroadcastEvent::new(
                            self.state.match_id.clone(),
                            BroadcastEventKind::Clutch,
                            now_ms,
                        )
                        .with_player(killer)
                        .with_description(format!("{name} by {killer}"))
                        .with_replay_tag(true)
                        .with_payload(ev.clone()),
                    );
                    changed = true;
                }
            }
        }

        // LoL clock counts up: show elapsed game time as `+mm:ss`.
        if game_end_winner.is_some() {
            if self.clock.phase() != ClockPhase::PostMatch {
                mutate_clock(&mut self.clock, |cs| {
                    cs.overtime_elapsed_ms = (game_time * 1000.0).round() as i64;
                    cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                });
                let transitions = self.clock.finish(now_ms);
                self.sync_clock();
                let mut ended = events_for_transitions(&self.state, &transitions, now_ms);
                for event in &mut ended {
                    let mut updated = event.clone().with_payload(json!({
                        "winner": game_end_winner,
                        "blue_score": self.state.blue_score,
                        "orange_score": self.state.orange_score,
                        "game_time": game_time,
                    }));
                    updated.replay_tag = false;
                    *event = updated;
                }
                events.extend(ended);
                changed = true;
            }
        } else if self.clock.phase() != ClockPhase::PostMatch {
            mutate_clock(&mut self.clock, |cs| {
                cs.phase = ClockPhase::OvertimeCountUp;
                cs.remaining_ms = 0;
                cs.overtime_elapsed_ms = (game_time * 1000.0).round() as i64;
                cs.countdown_ms = 0;
                cs.paused_from = None;
                cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
            });
            self.sync_clock();
            changed = true;
        }

        if changed || !events.is_empty() {
            self.state.updated_at_ms = now_ms;
            self.state.recompute_heat();
        }
        out.extend(events.into_iter().map(AdapterMessage::Event));
        if changed {
            out.push(AdapterMessage::state(&self.state));
        }
        out
    }
}

#[async_trait]
impl GameAdapter for LolLiveAdapter {
    fn name(&self) -> &str {
        ADAPTER_NAME
    }

    fn health(&self) -> AdapterHealth {
        self.state.adapter_health
    }

    async fn run(&mut self, tx: mpsc::Sender<AdapterMessage>) -> Result<(), AdapterError> {
        let interval = Duration::from_millis(self.config.poll_interval_ms.max(10));
        loop {
            if tx.is_closed() {
                return Ok(());
            }
            match self.source.fetch_allgamedata().await {
                Ok(payload) => {
                    let msgs = self.handle_payload(&payload, wall_clock_ms());
                    if send_all(&tx, msgs).await.is_err() {
                        return Ok(());
                    }
                }
                Err(err) => {
                    tracing::warn!(adapter = ADAPTER_NAME, error = %err, "LoL Live Client poll failed");
                    if self.state.adapter_health != AdapterHealth::ManualOverride {
                        self.state.adapter_health = AdapterHealth::Disconnected;
                    }
                    if let Some(msg) =
                        health_change(ADAPTER_NAME, &mut self.health, self.state.adapter_health)
                    {
                        let _ = tx.send(msg).await;
                    }
                }
            }
            tokio::time::sleep(interval).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload() -> Value {
        json!({
            "gameData": {"gameTime": 742.5, "mapName": "Summoner's Rift", "gameMode": "CLASSIC"},
            "allPlayers": [
                {"championName": "Ahri", "team": "ORDER", "scores": {"kills": 7, "deaths": 1, "assists": 5}},
                {"championName": "Lee Sin", "team": "ORDER", "scores": {"kills": 5, "deaths": 2, "assists": 8}},
                {"championName": "Jinx", "team": "CHAOS", "scores": {"kills": 6, "deaths": 3, "assists": 2}},
                {"championName": "Thresh", "team": "CHAOS", "scores": {"kills": 3, "deaths": 4, "assists": 9}}
            ],
            "events": [
                {"EventID": 1, "EventName": "GameStart", "EventTime": 0.0},
                {"EventID": 2, "EventName": "DragonKill", "EventTime": 420.0, "KillerName": "Lee Sin"}
            ]
        })
    }

    #[test]
    fn parses_scores_players_clock_and_clutch_events() {
        let mut adapter = LolLiveAdapter::with_source(LolConfig::default(), Box::new(DummySource));
        let msgs = adapter.handle_payload(&sample_payload(), 10_000);
        let state = adapter.state();
        assert_eq!(state.blue_score, 12);
        assert_eq!(state.orange_score, 9);
        assert_eq!(state.blue.name, "Blue Squad");
        assert_eq!(state.players.len(), 4);
        assert_eq!(state.clock.phase, ClockPhase::OvertimeCountUp);
        assert_eq!(state.clock.display(), "+12:22");
        assert!(msgs
            .iter()
            .any(|m| matches!(m, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Clutch)));
        // Re-sending the same payload does not duplicate the dragon event.
        let msgs = adapter.handle_payload(&sample_payload(), 11_000);
        assert!(!msgs
            .iter()
            .any(|m| matches!(m, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Clutch)));
    }

    #[test]
    fn game_end_ends_match() {
        let mut adapter = LolLiveAdapter::with_source(LolConfig::default(), Box::new(DummySource));
        let mut payload = sample_payload();
        payload["events"].as_array_mut().unwrap().push(json!({
            "EventID": 99, "EventName": "GameEnd", "EventTime": 1800.0, "WinningTeam": "Order"
        }));
        payload["gameData"]["gameTime"] = json!(1800.0);
        let msgs = adapter.handle_payload(&payload, 20_000);
        assert_eq!(adapter.state().clock.phase, ClockPhase::PostMatch);
        assert!(msgs
            .iter()
            .any(|m| matches!(m, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::MatchEnd)));
    }

    struct DummySource;

    #[async_trait]
    impl LolDataSource for DummySource {
        async fn fetch_allgamedata(&self) -> Result<Value, AdapterError> {
            Err(AdapterError::Transport("offline".into()))
        }
    }
}
