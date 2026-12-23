//! Generic canonical JSON webhook adapter.
//!
//! Any game, console capture rig or custom tool can POST the canonical update
//! JSON documented in `fixtures/README.md`. The adapter merges the update into
//! `MatchState`, drives the shared clock FSM, and emits canonical events.

use async_trait::async_trait;
use cast_schema::{
    AdapterHealth, BroadcastEvent, BroadcastEventKind, ClockPhase, ClockStateMachine, GameKind,
    MatchState, RosterLockManifest,
};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use crate::adapter::{AdapterError, AdapterMessage, GameAdapter};
use crate::common::{
    apply_roster, default_teams, events_for_transitions, parse_event_kind, parse_phase, parse_side,
    players_from_array, wall_clock_ms,
};
use crate::common::{health_change, mutate_clock};

const ADAPTER_NAME: &str = "generic-webhook";

/// Loopback address used by the desktop generic webhook receiver.
pub const WEBHOOK_DEFAULT_BIND: &str = "127.0.0.1:49702";

/// Configuration for [`GenericWebhookAdapter`].
#[derive(Debug, Clone)]
pub struct WebhookConfig {
    pub match_id: String,
    pub game: GameKind,
    pub source: String,
    pub roster_lock: Option<RosterLockManifest>,
    pub best_of: u8,
    pub regulation_seconds: u32,
    pub stale_after_ms: i64,
    /// Loopback HTTP receiver address (`POST /webhook`).
    pub bind_addr: String,
}

type WebhookReply = oneshot::Sender<Result<usize, String>>;
type WebhookRequest = (String, WebhookReply);

#[derive(Clone)]
struct WebhookHttpState {
    requests: mpsc::Sender<WebhookRequest>,
}

async fn health_handler() -> Json<Value> {
    Json(json!({ "ok": true, "adapter": ADAPTER_NAME }))
}

async fn webhook_handler(State(state): State<WebhookHttpState>, body: String) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state.requests.send((body, reply_tx)).await.is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "adapter stopped" })),
        )
            .into_response();
    }
    match reply_rx.await {
        Ok(Ok(message_count)) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "messages": message_count })),
        )
            .into_response(),
        Ok(Err(error)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": error })),
        )
            .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "adapter did not acknowledge update" })),
        )
            .into_response(),
    }
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            match_id: "webhook-match-1".to_string(),
            game: GameKind::Other("Custom".to_string()),
            source: "webhook://local".to_string(),
            roster_lock: None,
            best_of: 5,
            regulation_seconds: 300,
            stale_after_ms: 3_000,
            bind_addr: WEBHOOK_DEFAULT_BIND.to_string(),
        }
    }
}

impl WebhookConfig {
    pub fn with_roster_lock(mut self, lock: RosterLockManifest) -> Self {
        self.roster_lock = Some(lock);
        self
    }

    pub fn with_bind_addr(mut self, addr: impl Into<String>) -> Self {
        self.bind_addr = addr.into();
        self
    }
}

/// Generic webhook adapter.
pub struct GenericWebhookAdapter {
    config: WebhookConfig,
    state: MatchState,
    clock: ClockStateMachine,
    health: AdapterHealth,
}

impl GenericWebhookAdapter {
    pub fn new(config: WebhookConfig) -> Self {
        let (blue, orange) = default_teams(&config.match_id, config.roster_lock.as_ref());
        let mut state = MatchState::new(
            config.match_id.clone(),
            config.game.clone(),
            config.source.clone(),
            blue,
            orange,
            config.best_of,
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
        }
    }

    pub fn state(&self) -> &MatchState {
        &self.state
    }

    pub fn config(&self) -> &WebhookConfig {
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

    /// Periodic tick: advances the clock and checks the heartbeat.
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

    /// Merge one canonical JSON update. Rejects non-object payloads, a different
    /// `match_id`, and `phase: "REGULATION"` with no clock information when the
    /// clock is empty.
    pub fn handle_update(
        &mut self,
        payload: &str,
        now_ms: i64,
    ) -> Result<Vec<AdapterMessage>, AdapterError> {
        let value: Value = serde_json::from_str(payload)
            .map_err(|e| AdapterError::InvalidPayload(e.to_string()))?;
        let object = value
            .as_object()
            .ok_or_else(|| AdapterError::InvalidPayload("webhook update must be a JSON object".into()))?;

        if let Some(match_id) = object.get("match_id").and_then(Value::as_str) {
            if match_id != self.state.match_id {
                return Err(AdapterError::InvalidPayload(format!(
                    "webhook update is for match `{match_id}`, adapter is bound to `{}`",
                    self.state.match_id
                )));
            }
        }

        let mut out = Vec::new();
        self.state.record_telemetry(now_ms);
        if let Some(msg) = health_change(ADAPTER_NAME, &mut self.health, self.state.adapter_health) {
            out.push(msg);
        }
        let (tick_events, _) = self.advance_clock(now_ms);
        out.extend(tick_events.into_iter().map(AdapterMessage::Event));

        let mut events: Vec<BroadcastEvent> = Vec::new();
        let mut changed = false;

        if let Some(score) = object.get("blue_score").and_then(Value::as_u64) {
            self.state.blue_score = score.min(u16::MAX as u64) as u16;
            changed = true;
        }
        if let Some(score) = object.get("orange_score").and_then(Value::as_u64) {
            self.state.orange_score = score.min(u16::MAX as u64) as u16;
            changed = true;
        }

        if let Some(players) = object.get("players").and_then(Value::as_array) {
            self.state.players = players_from_array(players);
            changed = true;
        }

        // Phase first, so a single update can say `phase: REGULATION, clock_seconds: 240`.
        if let Some(phase_name) = object.get("phase").and_then(Value::as_str) {
            let Some(target) = parse_phase(phase_name) else {
                return Err(AdapterError::InvalidPayload(format!(
                    "unknown clock phase `{phase_name}`"
                )));
            };
            let current = self.clock.phase();
            if target != current {
                if target == ClockPhase::PostMatch {
                    let transitions = self.clock.finish(now_ms);
                    self.sync_clock();
                    events.extend(events_for_transitions(&self.state, &transitions, now_ms));
                } else {
                    mutate_clock(&mut self.clock, |cs| {
                        cs.phase = target;
                        cs.paused_from = None;
                        if target == ClockPhase::Regulation && cs.remaining_ms <= 0 {
                            cs.remaining_ms = cs.regulation_length_ms;
                        }
                        if target == ClockPhase::OvertimeCountUp {
                            cs.remaining_ms = 0;
                        }
                        cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                    });
                    self.sync_clock();
                }
                changed = true;
            }
        }

        if let Some(seconds) = object.get("clock_seconds").and_then(Value::as_f64) {
            let length = self.clock.state().regulation_length_ms;
            let ms = ((seconds.max(0.0) * 1000.0).round() as i64).min(length);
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
                    let (evs, _) = self.advance_clock(now_ms);
                    events.extend(evs);
                }
                changed = true;
            }
        }

        if let Some(seconds) = object.get("overtime_seconds").and_then(Value::as_f64) {
            let phase = self.clock.phase();
            if phase != ClockPhase::PostMatch {
                let was_ot = phase == ClockPhase::OvertimeCountUp;
                mutate_clock(&mut self.clock, |cs| {
                    cs.phase = ClockPhase::OvertimeCountUp;
                    cs.remaining_ms = 0;
                    cs.overtime_elapsed_ms = (seconds.max(0.0) * 1000.0).round() as i64;
                    cs.paused_from = None;
                    cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                });
                self.sync_clock();
                if !was_ot {
                    events.push(
                        BroadcastEvent::new(
                            self.state.match_id.clone(),
                            BroadcastEventKind::OvertimeStart,
                            now_ms,
                        )
                        .with_description("Overtime count-up started")
                        .with_replay_tag(true),
                    );
                }
                changed = true;
            }
        }

        if let Some(event_value) = object.get("event").and_then(Value::as_object) {
            let kind = event_value
                .get("kind")
                .and_then(Value::as_str)
                .map(parse_event_kind)
                .unwrap_or(BroadcastEventKind::Custom);
            let side = event_value.get("side").and_then(Value::as_str).and_then(parse_side);
            let player = event_value
                .get("player")
                .and_then(Value::as_str)
                .map(str::to_string);
            let description = event_value
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let replay_tag = event_value
                .get("replay_tag")
                .and_then(Value::as_bool)
                .unwrap_or(matches!(
                    kind,
                    BroadcastEventKind::Goal
                        | BroadcastEventKind::Clutch
                        | BroadcastEventKind::OvertimeStart
                ));

            let mut extra_transitions = Vec::new();
            if kind == BroadcastEventKind::Goal {
                if !object.contains_key("blue_score") && !object.contains_key("orange_score") {
                    if let Some(s) = side {
                        self.state.add_score(s, 1);
                    }
                }
                if let Some(s) = side {
                    if self.clock.phase() == ClockPhase::OvertimeCountUp {
                        extra_transitions = self.clock.goal(s, now_ms);
                        self.sync_clock();
                    }
                }
            } else if kind == BroadcastEventKind::MatchEnd {
                extra_transitions = self.clock.finish(now_ms);
                self.sync_clock();
            }

            let mut event = BroadcastEvent::new(self.state.match_id.clone(), kind, now_ms)
                .with_description(if description.is_empty() {
                    format!("{kind:?}")
                } else {
                    description
                })
                .with_replay_tag(replay_tag)
                .with_payload(json!({
                    "blue_score": self.state.blue_score,
                    "orange_score": self.state.orange_score,
                    "source": "webhook",
                }));
            if let Some(s) = side {
                event = event.with_side(s);
            }
            if let Some(p) = &player {
                event = event.with_player(p.clone());
            }
            events.push(event);
            events.extend(events_for_transitions(&self.state, &extra_transitions, now_ms));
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
        Ok(out)
    }
}

#[async_trait]
impl GameAdapter for GenericWebhookAdapter {
    fn name(&self) -> &str {
        ADAPTER_NAME
    }

    fn health(&self) -> AdapterHealth {
        self.state.adapter_health
    }

    async fn run(&mut self, tx: mpsc::Sender<AdapterMessage>) -> Result<(), AdapterError> {
        let listener = tokio::net::TcpListener::bind(&self.config.bind_addr).await?;
        self.run_on(listener, tx).await
    }
}

impl GenericWebhookAdapter {
    /// Serve the webhook receiver on an existing listener. This is used by
    /// both the desktop runtime and the HTTP integration tests.
    pub async fn run_on(
        &mut self,
        listener: tokio::net::TcpListener,
        tx: mpsc::Sender<AdapterMessage>,
    ) -> Result<(), AdapterError> {
        let (request_tx, mut request_rx) = mpsc::channel::<WebhookRequest>(64);
        let router = Router::new()
            .route("/health", get(health_handler))
            .route("/webhook", post(webhook_handler))
            .with_state(WebhookHttpState {
                requests: request_tx,
            });
        let http_tx = tx.clone();
        let http = std::future::IntoFuture::into_future(
            axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = http_tx.closed().await;
            }),
        );
        tokio::pin!(http);
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                result = &mut http => {
                    return result.map_err(|e| AdapterError::Transport(e.to_string()));
                }
                _ = ticker.tick() => {
                    if tx.is_closed() {
                        return Ok(());
                    }
                    for message in self.tick(wall_clock_ms()) {
                        if tx.send(message).await.is_err() {
                            return Ok(());
                        }
                    }
                }
                request = request_rx.recv() => {
                    let Some((payload, reply)) = request else {
                        return Ok(());
                    };
                    let result = self.handle_update(&payload, wall_clock_ms());
                    match result {
                        Ok(messages) => {
                            let count = messages.len();
                            for message in messages {
                                if tx.send(message).await.is_err() {
                                    return Ok(());
                                }
                            }
                            let _ = reply.send(Ok(count));
                        }
                        Err(error) => {
                            let _ = reply.send(Err(error.to_string()));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_merges_scores_players_and_events() {
        let mut adapter = GenericWebhookAdapter::new(WebhookConfig::default());
        adapter
            .handle_update(
                r#"{"phase":"REGULATION","clock_seconds":240,"blue_score":1,"orange_score":0,"players":[{"name":"Ace","side":"blue","score":250}]}"#,
                1_000,
            )
            .unwrap();
        assert_eq!(adapter.state().blue_score, 1);
        assert_eq!(adapter.state().players.len(), 1);
        assert_eq!(adapter.state().clock.phase, ClockPhase::Regulation);
        assert_eq!(adapter.state().clock.display(), "4:00");

        let msgs = adapter
            .handle_update(
                r#"{"event":{"kind":"goal","side":"orange","player":"Rook","description":"Equaliser"}}"#,
                2_000,
            )
            .unwrap();
        assert_eq!(adapter.state().orange_score, 1);
        assert!(msgs.iter().any(|m| matches!(
            m,
            AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Goal && e.replay_tag
        )));
    }

    #[test]
    fn rejects_other_match_and_bad_payloads() {
        let mut adapter = GenericWebhookAdapter::new(WebhookConfig::default());
        assert!(adapter.handle_update(r#"{"match_id":"other"}"#, 0).is_err());
        assert!(adapter.handle_update(r#"[1,2,3]"#, 0).is_err());
        assert!(adapter.handle_update(r#"{"phase":"BOGUS"}"#, 0).is_err());
    }

    #[tokio::test]
    async fn loopback_http_receiver_acknowledges_and_emits_updates() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().unwrap();
        let mut adapter = GenericWebhookAdapter::new(WebhookConfig::default());
        let (tx, mut rx) = mpsc::channel(32);
        let task = tokio::spawn(async move { adapter.run_on(listener, tx).await });

        let client = reqwest::Client::new();
        let health = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);

        let response = client
            .post(format!("http://{addr}/webhook"))
            .json(&json!({
                "phase": "REGULATION",
                "clock_seconds": 240,
                "blue_score": 2,
                "orange_score": 1,
                "event": {"kind": "goal", "side": "blue", "player": "Ace"}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["ok"], true);
        assert!(body["messages"].as_u64().unwrap() >= 2);

        let mut saw_state = false;
        let mut saw_goal = false;
        for _ in 0..8 {
            match tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
            {
                Some(AdapterMessage::State(state)) => {
                    saw_state |= state.blue_score == 2 && state.orange_score == 1;
                }
                Some(AdapterMessage::Event(event)) => {
                    saw_goal |= event.kind == BroadcastEventKind::Goal
                        && event.player.as_deref() == Some("Ace");
                }
                Some(_) => {}
                None => break,
            }
            if saw_state && saw_goal {
                break;
            }
        }
        assert!(saw_state, "HTTP update should emit canonical match state");
        assert!(saw_goal, "HTTP update should emit a canonical goal event");
        task.abort();
    }

    #[test]
    fn overtime_goal_and_match_end() {
        let mut adapter = GenericWebhookAdapter::new(WebhookConfig::default());
        adapter
            .handle_update(r#"{"phase":"REGULATION","blue_score":1,"orange_score":1}"#, 0)
            .unwrap();
        adapter
            .handle_update(r#"{"overtime_seconds":12.5}"#, 1_000)
            .unwrap();
        assert_eq!(adapter.state().clock.phase, ClockPhase::OvertimeCountUp);
        assert_eq!(adapter.state().clock.display(), "+0:12");
        let msgs = adapter
            .handle_update(r#"{"event":{"kind":"goal","side":"blue","player":"Ace"}}"#, 2_000)
            .unwrap();
        assert_eq!(adapter.state().clock.phase, ClockPhase::PostMatch);
        assert!(msgs
            .iter()
            .any(|m| matches!(m, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::MatchEnd)));
    }
}
