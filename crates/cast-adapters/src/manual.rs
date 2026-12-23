//! Universal Manual Producer adapter.
//!
//! Drives the canonical schema from hotkeys, the touch deck, or any game that
//! has no telemetry API (Valorant, Apex, Smash, CoD, iRacing, indie titles).
//! It is also the manual control path unlocked when an automated adapter goes
//! stale.

use async_trait::async_trait;
use cast_schema::{
    AdapterHealth, BroadcastEvent, BroadcastEventKind, ClockPhase, ClockStateMachine, GameKind,
    MatchState, RosterLockManifest, Side, TeamIdentity,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;

use crate::adapter::{send_all, AdapterError, AdapterMessage, GameAdapter};
use crate::common::{
    apply_roster, events_for_transitions, mutate_clock, wall_clock_ms,
};

const ADAPTER_NAME: &str = "universal-manual";

/// Configuration for [`UniversalManualAdapter`].
#[derive(Debug, Clone)]
pub struct ManualConfig {
    pub match_id: String,
    pub game: GameKind,
    pub source: String,
    pub blue: TeamIdentity,
    pub orange: TeamIdentity,
    pub best_of: u8,
    pub regulation_seconds: u32,
    pub roster_lock: Option<RosterLockManifest>,
    pub now_ms: i64,
}

impl Default for ManualConfig {
    fn default() -> Self {
        Self {
            match_id: "manual-match-1".to_string(),
            game: GameKind::Manual,
            source: "local://manual".to_string(),
            blue: TeamIdentity::new("manual-blue", "Blue Squad", "BLU", "#38BDF8", "#0C0C0F"),
            orange: TeamIdentity::new("manual-orange", "Orange Squad", "ORG", "#FF8A3D", "#0C0C0F"),
            best_of: 5,
            regulation_seconds: 300,
            roster_lock: None,
            now_ms: 0,
        }
    }
}

/// Operator commands accepted by the Universal Manual adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ManualCommand {
    /// Start or resume the regulation clock.
    StartClock,
    Pause,
    Resume,
    /// Reset to regulation with a specific length.
    ResetClock { seconds: u32 },
    /// Add points to a side (a goal in OT ends the match).
    AddScore { side: Side, points: u16 },
    SetScore { side: Side, score: u16 },
    /// Set the regulation clock to an exact number of seconds.
    SetClock { remaining_seconds: f64 },
    /// Jump the clock forward (positive) or back (negative).
    AdjustClock { delta_seconds: f64 },
    /// Force overtime count-up.
    StartOvertime,
    Intermission,
    Finish,
    /// Publish an arbitrary broadcast event (for example a lower-third cue).
    EmitEvent {
        kind: BroadcastEventKind,
        #[serde(default)]
        side: Option<Side>,
        #[serde(default)]
        player: Option<String>,
        #[serde(default)]
        description: String,
        #[serde(default)]
        replay_tag: bool,
    },
}

/// Manual producer adapter. Health is always `ManualOverride`.
pub struct UniversalManualAdapter {
    #[allow(dead_code)]
    config: ManualConfig,
    state: MatchState,
    clock: ClockStateMachine,
}

impl UniversalManualAdapter {
    pub fn new(config: ManualConfig) -> Self {
        let mut state = MatchState::new(
            config.match_id.clone(),
            config.game.clone(),
            config.source.clone(),
            config.blue.clone(),
            config.orange.clone(),
            config.best_of,
            config.regulation_seconds,
            config.now_ms,
        );
        if let Some(lock) = &config.roster_lock {
            let _ = apply_roster(&mut state, lock);
        }
        state.adapter_health = AdapterHealth::ManualOverride;
        let clock = ClockStateMachine::from_state(state.clock.clone());
        Self { config, state, clock }
    }

    pub fn state(&self) -> &MatchState {
        &self.state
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

    fn resolve_zero_regulation(&mut self, now_ms: i64, events: &mut Vec<BroadcastEvent>) {
        if self.clock.phase() == ClockPhase::Regulation && self.clock.state().remaining_ms <= 0 {
            let transitions = self
                .clock
                .tick(now_ms, self.state.blue_score, self.state.orange_score);
            self.sync_clock();
            events.extend(events_for_transitions(&self.state, &transitions, now_ms));
        }
    }

    /// Periodic tick: advances the clock. Health stays `ManualOverride`.
    pub fn tick(&mut self, now_ms: i64) -> Vec<AdapterMessage> {
        let mut out = Vec::new();
        let (events, changed) = self.advance_clock(now_ms);
        out.extend(events.into_iter().map(AdapterMessage::Event));
        if changed {
            out.push(AdapterMessage::state(&self.state));
        }
        out
    }

    /// Apply one operator command at a controlled timestamp.
    pub fn apply_command(&mut self, cmd: ManualCommand, now_ms: i64) -> Vec<AdapterMessage> {
        let mut events: Vec<BroadcastEvent> = Vec::new();
        let mut changed = false;

        let (tick_events, tick_changed) = self.advance_clock(now_ms);
        events.extend(tick_events);
        changed |= tick_changed;

        match cmd {
            ManualCommand::StartClock => match self.clock.phase() {
                ClockPhase::PreMatch | ClockPhase::Intermission | ClockPhase::PostMatch => {
                    self.clock.reset_regulation(now_ms, None);
                    self.sync_clock();
                    events.push(
                        BroadcastEvent::new(
                            self.state.match_id.clone(),
                            BroadcastEventKind::MatchStart,
                            now_ms,
                        )
                        .with_description(format!(
                            "Clock started — {} vs {}",
                            self.state.blue.name, self.state.orange.name
                        )),
                    );
                    changed = true;
                }
                ClockPhase::Paused => {
                    self.clock.resume(now_ms);
                    self.sync_clock();
                    changed = true;
                }
                _ => {}
            },
            ManualCommand::Pause => {
                let transitions = self.clock.pause(now_ms);
                if !transitions.is_empty() {
                    self.sync_clock();
                    changed = true;
                }
            }
            ManualCommand::Resume => {
                let transitions = self.clock.resume(now_ms);
                if !transitions.is_empty() {
                    self.sync_clock();
                    changed = true;
                }
            }
            ManualCommand::ResetClock { seconds } => {
                self.clock.reset_regulation(now_ms, Some(seconds));
                self.sync_clock();
                events.push(
                    BroadcastEvent::new(
                        self.state.match_id.clone(),
                        BroadcastEventKind::Kickoff,
                        now_ms,
                    )
                    .with_description(format!("Clock reset to {seconds}s")),
                );
                changed = true;
            }
            ManualCommand::AddScore { side, points } => {
                self.state.add_score(side, points);
                let was_overtime = self.clock.phase() == ClockPhase::OvertimeCountUp;
                let team = self.state.team(side).name.clone();
                events.push(
                    BroadcastEvent::new(
                        self.state.match_id.clone(),
                        BroadcastEventKind::Goal,
                        now_ms,
                    )
                    .with_side(side)
                    .with_description(format!(
                        "Score for {team} (+{points}) — {} {}-{} {}",
                        self.state.blue.name,
                        self.state.blue_score,
                        self.state.orange_score,
                        self.state.orange.name
                    ))
                    .with_replay_tag(true)
                    .with_payload(json!({
                        "blue_score": self.state.blue_score,
                        "orange_score": self.state.orange_score,
                        "overtime": was_overtime,
                        "points": points,
                    })),
                );
                if was_overtime {
                    let transitions = self.clock.goal(side, now_ms);
                    self.sync_clock();
                    events.extend(events_for_transitions(&self.state, &transitions, now_ms));
                }
                changed = true;
            }
            ManualCommand::SetScore { side, score } => {
                self.state.set_score(side, score);
                changed = true;
            }
            ManualCommand::SetClock { remaining_seconds } => {
                let length = self.clock.state().regulation_length_ms;
                let ms = ((remaining_seconds.max(0.0) * 1000.0).round() as i64).min(length);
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
                    self.resolve_zero_regulation(now_ms, &mut events);
                    changed = true;
                }
            }
            ManualCommand::AdjustClock { delta_seconds } => {
                let delta_ms = (delta_seconds * 1000.0).round() as i64;
                let phase = self.clock.phase();
                if phase == ClockPhase::OvertimeCountUp {
                    mutate_clock(&mut self.clock, |cs| {
                        cs.overtime_elapsed_ms = (cs.overtime_elapsed_ms + delta_ms).max(0);
                        cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                    });
                    self.sync_clock();
                    changed = true;
                } else if matches!(
                    phase,
                    ClockPhase::Regulation | ClockPhase::Countdown | ClockPhase::Paused
                ) {
                    let length = self.clock.state().regulation_length_ms;
                    mutate_clock(&mut self.clock, |cs| {
                        cs.remaining_ms = (cs.remaining_ms + delta_ms).clamp(0, length);
                        cs.last_tick_ms = now_ms.max(cs.last_tick_ms);
                    });
                    self.sync_clock();
                    self.resolve_zero_regulation(now_ms, &mut events);
                    changed = true;
                }
            }
            ManualCommand::StartOvertime => {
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
                    .with_description("Overtime count-up started by producer")
                    .with_replay_tag(true),
                );
                changed = true;
            }
            ManualCommand::Intermission => {
                let transitions = self.clock.start_intermission(now_ms);
                if !transitions.is_empty() {
                    self.sync_clock();
                    events.push(
                        BroadcastEvent::new(
                            self.state.match_id.clone(),
                            BroadcastEventKind::Intermission,
                            now_ms,
                        )
                        .with_description("Intermission started"),
                    );
                    changed = true;
                }
            }
            ManualCommand::Finish => {
                let transitions = self.clock.finish(now_ms);
                if !transitions.is_empty() {
                    self.sync_clock();
                    events.extend(events_for_transitions(&self.state, &transitions, now_ms));
                    changed = true;
                }
            }
            ManualCommand::EmitEvent {
                kind,
                side,
                player,
                description,
                replay_tag,
            } => {
                let mut event = BroadcastEvent::new(self.state.match_id.clone(), kind, now_ms)
                    .with_description(if description.is_empty() {
                        format!("{kind:?}")
                    } else {
                        description
                    })
                    .with_replay_tag(replay_tag);
                if let Some(s) = side {
                    event = event.with_side(s);
                }
                if let Some(p) = &player {
                    event = event.with_player(p.clone());
                }
                if kind == BroadcastEventKind::Goal {
                    if let Some(s) = side {
                        self.state.add_score(s, 1);
                        event = event.with_replay_tag(true).with_payload(json!({
                            "blue_score": self.state.blue_score,
                            "orange_score": self.state.orange_score,
                        }));
                        if self.clock.phase() == ClockPhase::OvertimeCountUp {
                            let transitions = self.clock.goal(s, now_ms);
                            self.sync_clock();
                            let followups = events_for_transitions(&self.state, &transitions, now_ms);
                            events.push(event);
                            events.extend(followups);
                            self.state.updated_at_ms = now_ms;
                            self.state.recompute_heat();
                            let mut out: Vec<AdapterMessage> = Vec::new();
                            out.extend(events.into_iter().map(AdapterMessage::Event));
                            out.push(AdapterMessage::state(&self.state));
                            return out;
                        }
                        changed = true;
                    }
                }
                events.push(event);
            }
        }

        if changed {
            self.sync_clock();
            self.state.updated_at_ms = now_ms;
            self.state.recompute_heat();
        }
        let mut out: Vec<AdapterMessage> = events.into_iter().map(AdapterMessage::Event).collect();
        if changed {
            out.push(AdapterMessage::state(&self.state));
        }
        out
    }
}

#[async_trait]
impl GameAdapter for UniversalManualAdapter {
    fn name(&self) -> &str {
        ADAPTER_NAME
    }

    fn health(&self) -> AdapterHealth {
        AdapterHealth::ManualOverride
    }

    async fn run(&mut self, tx: mpsc::Sender<AdapterMessage>) -> Result<(), AdapterError> {
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if tx.is_closed() {
                return Ok(());
            }
            let msgs = self.tick(wall_clock_ms());
            send_all(&tx, msgs).await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter() -> UniversalManualAdapter {
        UniversalManualAdapter::new(ManualConfig::default())
    }

    #[test]
    fn start_pause_resume_and_adjust_clock() {
        let mut m = adapter();
        assert_eq!(m.state().clock.phase, ClockPhase::PreMatch);
        assert_eq!(m.state().adapter_health, AdapterHealth::ManualOverride);

        m.apply_command(ManualCommand::StartClock, 1_000);
        assert_eq!(m.state().clock.phase, ClockPhase::Regulation);
        assert_eq!(m.state().clock.display(), "5:00");

        m.apply_command(ManualCommand::Pause, 2_000);
        assert_eq!(m.state().clock.phase, ClockPhase::Paused);
        // 1.0s elapsed between StartClock (t=1000) and Pause (t=2000).
        assert_eq!(m.state().clock.remaining_ms, 299_000);
        m.tick(10_000);
        assert_eq!(m.state().clock.remaining_ms, 299_000);

        m.apply_command(ManualCommand::AdjustClock { delta_seconds: -30.0 }, 10_000);
        assert_eq!(m.state().clock.display(), "4:29");

        m.apply_command(ManualCommand::Resume, 11_000);
        assert_eq!(m.state().clock.phase, ClockPhase::Regulation);
        m.tick(12_000);
        assert_eq!(m.state().clock.remaining_ms, 268_000);
    }

    #[test]
    fn overtime_goal_ends_match() {
        let mut m = adapter();
        m.apply_command(ManualCommand::StartClock, 0);
        m.apply_command(ManualCommand::SetClock { remaining_seconds: 5.0 }, 1_000);
        m.apply_command(ManualCommand::AddScore { side: Side::Blue, points: 2 }, 2_000);
        m.apply_command(ManualCommand::AddScore { side: Side::Orange, points: 2 }, 3_000);
        // Clock runs to 0:00 tied -> overtime count-up.
        let msgs = m.tick(10_000);
        assert_eq!(m.state().clock.phase, ClockPhase::OvertimeCountUp);
        assert!(msgs
            .iter()
            .any(|x| matches!(x, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::OvertimeStart)));

        let msgs = m.apply_command(ManualCommand::AddScore { side: Side::Orange, points: 1 }, 12_000);
        assert_eq!(m.state().clock.phase, ClockPhase::PostMatch);
        assert_eq!(m.state().orange_score, 3);
        assert!(msgs
            .iter()
            .any(|x| matches!(x, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::Clutch)));
        assert!(msgs
            .iter()
            .any(|x| matches!(x, AdapterMessage::Event(e) if e.kind == BroadcastEventKind::MatchEnd)));
    }

    #[test]
    fn setting_clock_to_zero_triggers_fsm_not_stuck_clock() {
        let mut m = adapter();
        m.apply_command(ManualCommand::StartClock, 0);
        m.apply_command(ManualCommand::AddScore { side: Side::Blue, points: 1 }, 1_000);
        m.apply_command(ManualCommand::SetClock { remaining_seconds: 0.0 }, 2_000);
        assert_eq!(m.state().clock.phase, ClockPhase::PostMatch);
        assert_eq!(m.state().clock.display(), "0:00");
    }

    #[test]
    fn commands_deserialize_from_fixture_shape() {
        let cmd: ManualCommand =
            serde_json::from_str(r#"{"type":"add_score","side":"blue","points":1}"#).unwrap();
        assert_eq!(
            cmd,
            ManualCommand::AddScore {
                side: Side::Blue,
                points: 1
            }
        );
        let ev: ManualCommand = serde_json::from_str(
            r#"{"type":"emit_event","kind":"lower_third","description":"Caster intro","player":"Vex"}"#,
        )
        .unwrap();
        assert!(matches!(ev, ManualCommand::EmitEvent { kind: BroadcastEventKind::LowerThird, .. }));
    }
}
