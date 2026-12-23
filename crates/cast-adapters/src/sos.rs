//! Rocket League BakkesMod SOS observer adapter.
//!
//! Connects to the SOS WebSocket feed (`ws://127.0.0.1:49122` by default),
//! normalizes goals, clock, players (boost meters) and statfeed events into
//! `MatchState`, and applies Roster Lock so dirty lobby names never reach
//! overlays.

use std::time::Duration;

use async_trait::async_trait;
use cast_schema::{
    AdapterHealth, BroadcastEvent, BroadcastEventKind, ClockPhase, ClockStateMachine, GameKind,
    MatchState, RosterLockManifest, Side,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::adapter::{backoff_ms, send_all, AdapterError, AdapterMessage, GameAdapter};
use crate::common::{
    apply_roster, apply_unlocked_team_name, default_teams, events_for_transitions, health_change,
    mutate_clock, parse_side, players_from_array, wall_clock_ms,
};

const ADAPTER_NAME: &str = "rocket-league-sos";

/// Configuration for [`RocketLeagueSosAdapter`].
#[derive(Debug, Clone)]
pub struct SosConfig {
    /// SOS WebSocket endpoint.
    pub url: String,
    /// Match identifier used in events when no roster lock overrides it.
    pub match_id: String,
    pub game: GameKind,
    /// Observer feed label shown in the Director UI (for example `srt://observer-01`).
    pub source: String,
    /// Regulation length in seconds (Rocket League standard: 300).
    pub regulation_seconds: u32,
    /// Pre-kickoff countdown in seconds.
    pub countdown_seconds: u32,
    /// Official Roster Lock manifest. When set, locked names always win.
    pub roster_lock: Option<RosterLockManifest>,
    /// Telemetry is stale after this many milliseconds (default 3000).
    pub stale_after_ms: i64,
    /// Auto-reconnect exponential backoff base.
    pub backoff_base_ms: u64,
    /// Auto-reconnect exponential backoff cap.
    pub backoff_max_ms: u64,
}

impl Default for SosConfig {
    fn default() -> Self {
        Self {
            url: crate::SOS_DEFAULT_URL.to_string(),
            match_id: "rl-match-1".to_string(),
            game: GameKind::RocketLeague,
            source: "srt://observer-01".to_string(),
            regulation_seconds: 300,
            countdown_seconds: 3,
            roster_lock: None,
            stale_after_ms: 3_000,
            backoff_base_ms: 250,
            backoff_max_ms: 5_000,
        }
    }
}

impl SosConfig {
    pub fn with_roster_lock(mut self, lock: RosterLockManifest) -> Self {
        self.roster_lock = Some(lock);
        self
    }

    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }
}

/// Rocket League SOS adapter.
pub struct RocketLeagueSosAdapter {
    config: SosConfig,
    state: MatchState,
    clock: ClockStateMachine,
    health: AdapterHealth,
}

impl RocketLeagueSosAdapter {
    pub fn new(config: SosConfig) -> Self {
        let (blue, orange) = default_teams(&config.match_id, config.roster_lock.as_ref());
        let best_of = config.roster_lock.as_ref().map(|l| l.best_of).unwrap_or(5);
        let mut state = MatchState::new(
            config.match_id.clone(),
            config.game.clone(),
            config.source.clone(),
            blue,
            orange,
            best_of,
            config.regulation_seconds,
            0,
        );
        if let Some(lock) = &config.roster_lock {
            if apply_roster(&mut state, lock).is_ok() {
                state.roster_locked = true;
            }
        }
        let clock = ClockStateMachine::from_state(state.clock.clone());
        // Last reported health. The first successful run() connect reports Healthy.
        let health = AdapterHealth::Disconnected;
        Self {
            config,
            state,
            clock,
            health,
        }
    }

    /// Current canonical match state.
    pub fn state(&self) -> &MatchState {
        &self.state
    }

    /// Configuration in use.
    pub fn config(&self) -> &SosConfig {
        &self.config
    }

    /// Apply (or replace) the Roster Lock at runtime. Locked names immediately
    /// replace any dirty lobby names and can never be overwritten again.
    pub fn apply_roster_lock(
        &mut self,
        manifest: RosterLockManifest,
    ) -> Result<Vec<AdapterMessage>, AdapterError> {
        apply_roster(&mut self.state, &manifest)?;
        self.config.roster_lock = Some(manifest);
        let now = self.state.updated_at_ms;
        self.state.updated_at_ms = now;
        self.state.recompute_heat();
        Ok(vec![AdapterMessage::state(&self.state)])
    }

    fn sync_clock(&mut self) {
        self.state.clock = self.clock.state().clone();
    }

    /// Advance the clock FSM to `now_ms`. Returns transition events and whether
    /// the clock state changed.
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

    /// Periodic tick: advances the clock and checks the telemetry heartbeat.
    /// Call this every ~100 ms while the adapter is connected.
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

    /// Handle one SOS JSON message at a controlled timestamp. Pure with respect
    /// to the network, which makes fixtures and chaos tests deterministic.
    pub fn handle_message(&mut self, text: &str, now_ms: i64) -> Vec<AdapterMessage> {
        let value: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if kind.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::new();

        // A telemetry packet arrived: clear stale/degraded health.
        self.state.record_telemetry(now_ms);
        if let Some(msg) = health_change(ADAPTER_NAME, &mut self.health, self.state.adapter_health) {
            out.push(msg);
        }

        // Advance the clock to this message's timestamp before applying it.
        let (tick_events, _) = self.advance_clock(now_ms);
        out.extend(tick_events.into_iter().map(AdapterMessage::Event));

        let mut events: Vec<BroadcastEvent> = Vec::new();
        let mut changed = false;

        match kind.as_str() {
            "match_start" => {
                if let Some(names) = value.get("team_names").and_then(Value::as_object) {
                    apply_unlocked_team_name(
                        &mut self.state,
                        Side::Blue,
                        names.get("blue").and_then(Value::as_str),
                    );
                    apply_unlocked_team_name(
                        &mut self.state,
                        Side::Orange,
                        names.get("orange").and_then(Value::as_str),
                    );
                }
                let phase = self.clock.phase();
                if matches!(
                    phase,
                    ClockPhase::PreMatch | ClockPhase::Intermission | ClockPhase::PostMatch
                ) {
                    self.clock
                        .begin_countdown(now_ms, self.config.countdown_seconds);
                    if self.config.countdown_seconds == 0 {
                        self.clock.tick(
                            now_ms,
                            self.state.blue_score,
                            self.state.orange_score,
                        );
                    }
                    self.sync_clock();
                    self.state.adapter_health = AdapterHealth::Healthy;
                    events.push(
                        BroadcastEvent::new(
                            self.state.match_id.clone(),
                            BroadcastEventKind::MatchStart,
                            now_ms,
                        )
                        .with_description(format!(
                            "{} vs {} — roster {}",
                            self.state.blue.name,
                            self.state.orange.name,
                            if self.state.roster_locked {
                                "locked"
                            } else {
                                "unlocked"
                            }
                        ))
                        .with_payload(json!({
                            "blue": self.state.blue.name,
                            "orange": self.state.orange.name,
                            "roster_locked": self.state.roster_locked,
                        })),
                    );
                    changed = true;
                }
            }
            "kickoff" => {
                events.push(
                    BroadcastEvent::new(
                        self.state.match_id.clone(),
                        BroadcastEventKind::Kickoff,
                        now_ms,
                    )
                    .with_description(format!(
                        "Kickoff — {} vs {}",
                        self.state.blue.name, self.state.orange.name
                    )),
                );
            }
            "clock" => {
                let overtime = value
                    .get("overtime")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || value.get("overtime_elapsed_seconds").is_some();

                if overtime {
                    let elapsed = value
                        .get("overtime_elapsed_seconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .max(0.0);
                    let phase = self.clock.phase();
                    if !matches!(phase, ClockPhase::OvertimeCountUp | ClockPhase::PostMatch) {
                        mutate_clock(&mut self.clock, |cs| {
                            cs.phase = ClockPhase::OvertimeCountUp;
                            cs.remaining_ms = 0;
                            cs.overtime_elapsed_ms = (elapsed * 1000.0).round() as i64;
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
                            .with_description("Overtime count-up started")
                            .with_replay_tag(true),
                        );
                    } else if phase == ClockPhase::OvertimeCountUp {
                        mutate_clock(&mut self.clock, |cs| {
                            cs.overtime_elapsed_ms = (elapsed * 1000.0).round() as i64;
                            cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                        });
                        self.sync_clock();
                    }
                    changed = true;
                } else if let Some(seconds) = value.get("seconds_remaining").and_then(Value::as_f64)
                {
                    let seconds = seconds.max(0.0);
                    let length = self.clock.state().regulation_length_ms;
                    let ms = ((seconds * 1000.0).round() as i64).min(length);
                    let phase = self.clock.phase();
                    if matches!(
                        phase,
                        ClockPhase::Regulation | ClockPhase::Countdown | ClockPhase::Paused
                    ) {
                        mutate_clock(&mut self.clock, |cs| {
                            cs.remaining_ms = ms;
                            cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                        });
                        self.sync_clock();
                        if self.clock.phase() == ClockPhase::Regulation && ms == 0 {
                            // Let the FSM resolve 0:00: tie -> overtime, lead -> post match.
                            let (evs, _) = self.advance_clock(now_ms);
                            events.extend(evs);
                        }
                        changed = true;
                    }
                }
            }
            "goal" => {
                let side = match value.get("side").and_then(Value::as_str).and_then(parse_side) {
                    Some(s) => s,
                    None => return out,
                };
                let player = value
                    .get("player")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(score) = value.get("score").and_then(Value::as_object) {
                    if let Some(b) = score.get("blue").and_then(Value::as_u64) {
                        self.state.blue_score = b.min(u16::MAX as u64) as u16;
                    }
                    if let Some(o) = score.get("orange").and_then(Value::as_u64) {
                        self.state.orange_score = o.min(u16::MAX as u64) as u16;
                    }
                } else {
                    self.state.add_score(side, 1);
                }
                let speed = value.get("ball_speed_kph").and_then(Value::as_f64);
                let was_overtime = self.clock.phase() == ClockPhase::OvertimeCountUp;
                let transitions = self.clock.goal(side, now_ms);
                self.sync_clock();

                let team_name = self.state.team(side).name.clone();
                let description = match (player.as_deref(), speed, was_overtime) {
                    (Some(p), Some(kph), true) => {
                        format!("{p} ({team_name}) wins it in overtime at {kph:.0} kph")
                    }
                    (Some(p), Some(kph), false) => {
                        format!("Goal! {p} ({team_name}) at {kph:.0} kph")
                    }
                    (Some(p), _, true) => format!("{p} ({team_name}) wins it in overtime"),
                    (Some(p), _, false) => format!("Goal! {p} ({team_name})"),
                    (None, _, true) => format!("{team_name} wins it in overtime"),
                    (None, _, false) => format!("Goal for {team_name}"),
                };

                let mut event = BroadcastEvent::new(
                    self.state.match_id.clone(),
                    BroadcastEventKind::Goal,
                    now_ms,
                )
                .with_side(side)
                .with_description(description)
                .with_replay_tag(true)
                .with_payload(json!({
                    "blue_score": self.state.blue_score,
                    "orange_score": self.state.orange_score,
                    "ball_speed_kph": speed,
                    "overtime": was_overtime,
                    "team": team_name,
                    "player": player,
                }));
                if let Some(p) = &player {
                    event = event.with_player(p.clone());
                }
                events.push(event);
                events.extend(events_for_transitions(&self.state, &transitions, now_ms));
                changed = true;
            }
            "statfeed" => {
                let ev_name = value.get("event").and_then(Value::as_str).unwrap_or("");
                let side = value.get("side").and_then(Value::as_str).and_then(parse_side);
                let player = value
                    .get("player")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let had_score_payload = if let Some(score) = value.get("score").and_then(Value::as_object) {
                    let mut present = false;
                    if let Some(b) = score.get("blue").and_then(Value::as_u64) {
                        self.state.blue_score = b.min(u16::MAX as u64) as u16;
                        present = true;
                    }
                    if let Some(o) = score.get("orange").and_then(Value::as_u64) {
                        self.state.orange_score = o.min(u16::MAX as u64) as u16;
                        present = true;
                    }
                    present
                } else {
                    false
                };
                let kind = crate::common::parse_event_kind(ev_name);
                if kind == BroadcastEventKind::Goal {
                    if !had_score_payload {
                        if let Some(s) = side {
                            self.state.add_score(s, 1);
                        }
                    }
                    if let Some(s) = side {
                        if self.clock.phase() == ClockPhase::OvertimeCountUp {
                            let transitions = self.clock.goal(s, now_ms);
                            self.sync_clock();
                            events.extend(events_for_transitions(&self.state, &transitions, now_ms));
                        }
                    }
                }
                let replay_tag = matches!(kind, BroadcastEventKind::Goal | BroadcastEventKind::Clutch)
                    || value
                        .get("replay_tag")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                let mut event = BroadcastEvent::new(
                    self.state.match_id.clone(),
                    kind,
                    now_ms,
                )
                .with_replay_tag(replay_tag)
                .with_description(match (&player, side) {
                    (Some(p), Some(s)) => format!(
                        "{ev_name} — {p} ({})",
                        self.state.team(s).name
                    ),
                    (Some(p), None) => format!("{ev_name} — {p}"),
                    (None, Some(s)) => format!("{ev_name} — {}", self.state.team(s).name),
                    (None, None) => ev_name.to_string(),
                })
                .with_payload(json!({
                    "blue_score": self.state.blue_score,
                    "orange_score": self.state.orange_score,
                }));
                if let Some(s) = side {
                    event = event.with_side(s);
                }
                if let Some(p) = &player {
                    event = event.with_player(p.clone());
                }
                events.push(event);
                changed = true;
            }
            "players" => {
                if let Some(list) = value.get("players").and_then(Value::as_array) {
                    self.state.players = players_from_array(list);
                    changed = true;
                }
            }
            "match_end" => {
                let transitions = self.clock.finish(now_ms);
                self.sync_clock();
                events.extend(events_for_transitions(&self.state, &transitions, now_ms));
                changed = true;
            }
            _ => {}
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

    async fn connect_and_stream(
        &mut self,
        tx: &mpsc::Sender<AdapterMessage>,
    ) -> Result<(), AdapterError> {
        let (ws_stream, _) = tokio_tungstenite::connect_async(&self.config.url)
            .await
            .map_err(|e| AdapterError::WebSocket(e.to_string()))?;

        self.state.adapter_health = AdapterHealth::Healthy;
        if let Some(msg) = health_change(ADAPTER_NAME, &mut self.health, AdapterHealth::Healthy) {
            let _ = tx.send(msg).await;
        }

        let (mut write, mut read) = ws_stream.split();
        let mut ticker = tokio::time::interval(Duration::from_millis(100));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let msgs = self.tick(wall_clock_ms());
                    if send_all(tx, msgs).await.is_err() {
                        let _ = write.send(Message::Close(None)).await;
                        return Ok(());
                    }
                }
                incoming = read.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            let msgs = self.handle_message(text.as_str(), wall_clock_ms());
                            if send_all(tx, msgs).await.is_err() {
                                return Ok(());
                            }
                        }
                        Some(Ok(Message::Binary(bin))) => {
                            if let Ok(text) = String::from_utf8(bin.to_vec()) {
                                let msgs = self.handle_message(&text, wall_clock_ms());
                                if send_all(tx, msgs).await.is_err() {
                                    return Ok(());
                                }
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            let _ = write.send(Message::Pong(payload)).await;
                        }
                        Some(Ok(Message::Close(_))) | None => return Ok(()),
                        Some(Ok(_)) => {}
                        Some(Err(e)) => return Err(AdapterError::WebSocket(e.to_string())),
                    }
                }
            }
        }
    }
}

#[async_trait]
impl GameAdapter for RocketLeagueSosAdapter {
    fn name(&self) -> &str {
        ADAPTER_NAME
    }

    fn health(&self) -> AdapterHealth {
        self.state.adapter_health
    }

    async fn run(&mut self, tx: mpsc::Sender<AdapterMessage>) -> Result<(), AdapterError> {
        let mut attempt: u32 = 0;
        loop {
            if tx.is_closed() {
                return Ok(());
            }
            match self.connect_and_stream(&tx).await {
                Ok(()) => attempt = 0,
                Err(err) => {
                    tracing::warn!(adapter = ADAPTER_NAME, error = %err, "SOS feed error");
                }
            }
            if tx.is_closed() {
                return Ok(());
            }
            if self.state.adapter_health != AdapterHealth::ManualOverride {
                self.state.adapter_health = AdapterHealth::Disconnected;
            }
            if let Some(msg) = health_change(ADAPTER_NAME, &mut self.health, self.state.adapter_health) {
                let _ = tx.send(msg).await;
            }
            let delay = backoff_ms(attempt, self.config.backoff_base_ms, self.config.backoff_max_ms);
            attempt = attempt.saturating_add(1);
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cast_schema::TeamIdentity;

    fn lock() -> RosterLockManifest {
        RosterLockManifest::new(
            "league-1",
            "season-1",
            "rl-match-1",
            TeamIdentity::new("t-obs", "Obsidian", "OBS", "#38BDF8", "#0C0C0F"),
            TeamIdentity::new("t-apx", "Apex Nova", "APX", "#FF8A3D", "#0C0C0F"),
            5,
            1_000,
        )
    }

    #[test]
    fn roster_lock_is_applied_on_construction() {
        let adapter = RocketLeagueSosAdapter::new(
            SosConfig::default().with_roster_lock(lock()),
        );
        assert!(adapter.state().roster_locked);
        assert_eq!(adapter.state().blue.name, "Obsidian");
        assert_eq!(adapter.state().orange.name, "Apex Nova");
        assert_eq!(adapter.state().best_of, 5);
    }

    #[test]
    fn goal_in_overtime_ends_match_and_emits_events() {
        let mut adapter = RocketLeagueSosAdapter::new(
            SosConfig::default().with_roster_lock(lock()),
        );
        adapter.handle_message(r#"{"type":"match_start"}"#, 1_000);
        adapter.handle_message(r#"{"type":"clock","seconds_remaining":1.0}"#, 4_000);
        let msgs = adapter.tick(5_500);
        // 0:00 tie -> overtime count-up.
        assert_eq!(adapter.state().clock.phase, ClockPhase::OvertimeCountUp);
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::OvertimeStart
        )));

        let msgs = adapter.handle_message(
            r#"{"type":"goal","side":"blue","player":"Vex","ball_speed_kph":128,"score":{"blue":1,"orange":0}}"#,
            7_000,
        );
        assert_eq!(adapter.state().clock.phase, ClockPhase::PostMatch);
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Goal && e.replay_tag
        )));
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Clutch
        )));
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::MatchEnd
        )));
    }

    #[test]
    fn statfeed_goal_increments_score_once() {
        let mut adapter = RocketLeagueSosAdapter::new(SosConfig::default());
        adapter.handle_message(r#"{"type":"match_start"}"#, 0);
        adapter.handle_message(r#"{"type":"clock","seconds_remaining":200}"#, 3_000);
        adapter.handle_message(
            r#"{"type":"statfeed","event":"Goal","side":"orange","player":"Kilo"}"#,
            4_000,
        );
        assert_eq!(adapter.state().orange_score, 1);
        assert_eq!(adapter.state().blue_score, 0);
    }

    #[test]
    fn roster_lock_replaces_dirty_lobby_names_mid_match() {
        let mut adapter = RocketLeagueSosAdapter::new(SosConfig::default());
        adapter.handle_message(
            r#"{"type":"match_start","team_names":{"blue":"xX_dirty_lobby_Xx","orange":"lobby_orange_9"}}"#,
            0,
        );
        assert_eq!(adapter.state().blue.name, "xX_dirty_lobby_Xx");
        adapter.apply_roster_lock(lock()).unwrap();
        assert_eq!(adapter.state().blue.name, "Obsidian");
        // A later message with dirty names must not revert the lock.
        adapter.handle_message(
            r#"{"type":"match_start","team_names":{"blue":"still_dirty","orange":"also_dirty"}}"#,
            5_000,
        );
        assert_eq!(adapter.state().blue.name, "Obsidian");
        assert_eq!(adapter.state().orange.name, "Apex Nova");
    }
}
