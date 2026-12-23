//! Deterministic Clock & Overtime Finite State Machine.
//!
//! States: `PRE_MATCH`, `COUNTDOWN`, `REGULATION`, `OVERTIME_COUNTUP`,
//! `PAUSED`, `INTERMISSION`, `POST_MATCH`.
//!
//! Guarantees:
//! - A tied `REGULATION` clock that reaches 0:00 moves to `OVERTIME_COUNTUP`.
//! - A non-tied `REGULATION` clock that reaches 0:00 moves to `POST_MATCH`.
//! - A goal during `OVERTIME_COUNTUP` moves to `POST_MATCH`.
//! - The FSM never stays in `REGULATION` with 0 ms remaining after a tick.
//! - Backwards or duplicate timestamps never add time.
//! - `PAUSED` freezes the clock and resumes into the phase it came from.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::types::Side;

/// Clock phase. Serialized exactly as the blueprint names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum ClockPhase {
    #[serde(rename = "PRE_MATCH")]
    PreMatch,
    #[serde(rename = "COUNTDOWN")]
    Countdown,
    #[serde(rename = "REGULATION")]
    Regulation,
    #[serde(rename = "OVERTIME_COUNTUP")]
    OvertimeCountUp,
    #[serde(rename = "PAUSED")]
    Paused,
    #[serde(rename = "INTERMISSION")]
    Intermission,
    #[serde(rename = "POST_MATCH")]
    PostMatch,
}

impl ClockPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ClockPhase::PreMatch => "PRE_MATCH",
            ClockPhase::Countdown => "COUNTDOWN",
            ClockPhase::Regulation => "REGULATION",
            ClockPhase::OvertimeCountUp => "OVERTIME_COUNTUP",
            ClockPhase::Paused => "PAUSED",
            ClockPhase::Intermission => "INTERMISSION",
            ClockPhase::PostMatch => "POST_MATCH",
        }
    }
}

impl std::fmt::Display for ClockPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Serializable clock state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClockState {
    pub phase: ClockPhase,
    /// Configured regulation length in milliseconds.
    pub regulation_length_ms: i64,
    /// Regulation clock remaining in milliseconds (never below zero).
    pub remaining_ms: i64,
    /// Overtime count-up elapsed milliseconds.
    pub overtime_elapsed_ms: i64,
    /// Pre-match kickoff countdown remaining milliseconds.
    pub countdown_ms: i64,
    /// Phase to return to when un-pausing.
    pub paused_from: Option<ClockPhase>,
    /// Last timestamp processed by the FSM.
    pub last_tick_ms: i64,
    /// True when a producer manually overrode the clock.
    pub manual_override: bool,
}

impl ClockState {
    /// True when showing the overtime count-up clock.
    pub fn is_overtime(&self) -> bool {
        self.phase == ClockPhase::OvertimeCountUp
            || (self.phase == ClockPhase::Paused && self.paused_from == Some(ClockPhase::OvertimeCountUp))
    }

    /// Human broadcast clock, for example `2:18`, `0:24` or `+0:17`.
    pub fn display(&self) -> String {
        match self.phase {
            ClockPhase::Countdown => fmt_ceiling(self.countdown_ms),
            ClockPhase::OvertimeCountUp => format!("+{}", fmt_floor(self.overtime_elapsed_ms)),
            ClockPhase::Paused if self.paused_from == Some(ClockPhase::OvertimeCountUp) => {
                format!("+{}", fmt_floor(self.overtime_elapsed_ms))
            }
            _ => fmt_ceiling(self.remaining_ms),
        }
    }
}

fn fmt_floor(ms: i64) -> String {
    let total_seconds = (ms.max(0)) / 1000;
    format!("{}:{:02}", total_seconds / 60, total_seconds % 60)
}

fn fmt_ceiling(ms: i64) -> String {
    let total_seconds = ((ms.max(0)) + 999) / 1000;
    format!("{}:{:02}", total_seconds / 60, total_seconds % 60)
}

/// Side effects produced by an FSM transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClockTransition {
    CountdownStarted,
    RegulationStarted,
    OvertimeStarted,
    OvertimeWinner { side: Side },
    MatchEnded,
    Paused,
    Resumed,
    IntermissionStarted,
    ManualOverride,
    Reset,
}

/// Deterministic clock / overtime state machine.
#[derive(Debug, Clone, PartialEq)]
pub struct ClockStateMachine {
    state: ClockState,
}

impl ClockStateMachine {
    /// New machine in `PRE_MATCH`, full regulation clock.
    pub fn new(regulation_length_seconds: u32, now_ms: i64) -> Self {
        let length_ms = (regulation_length_seconds as i64).saturating_mul(1000);
        Self {
            state: ClockState {
                phase: ClockPhase::PreMatch,
                regulation_length_ms: length_ms,
                remaining_ms: length_ms,
                overtime_elapsed_ms: 0,
                countdown_ms: 0,
                paused_from: None,
                last_tick_ms: now_ms,
                manual_override: false,
            },
        }
    }

    /// Rehydrate a machine from a persisted state (SQLite / cloud sync).
    pub fn from_state(state: ClockState) -> Self {
        Self { state }
    }

    pub fn state(&self) -> &ClockState {
        &self.state
    }

    pub fn into_state(self) -> ClockState {
        self.state
    }

    pub fn phase(&self) -> ClockPhase {
        self.state.phase
    }

    /// Broadcast clock string for the current state.
    pub fn clock_display(&self) -> String {
        self.state.display()
    }

    /// Move from `PRE_MATCH`, `INTERMISSION` or `POST_MATCH` into `COUNTDOWN`.
    pub fn begin_countdown(&mut self, now_ms: i64, countdown_seconds: u32) -> Vec<ClockTransition> {
        match self.state.phase {
            ClockPhase::PreMatch | ClockPhase::Intermission | ClockPhase::PostMatch => {
                self.state.phase = ClockPhase::Countdown;
                self.state.countdown_ms = (countdown_seconds as i64).saturating_mul(1000);
                self.state.remaining_ms = self.state.regulation_length_ms;
                self.state.overtime_elapsed_ms = 0;
                self.state.paused_from = None;
                self.state.manual_override = false;
                self.advance_clock_mark(now_ms);
                vec![ClockTransition::CountdownStarted]
            }
            _ => Vec::new(),
        }
    }

    /// Advance the clock to `now_ms`. `blue_score` / `orange_score` decide the
    /// regulation tie-break at 0:00.
    pub fn tick(&mut self, now_ms: i64, blue_score: u16, orange_score: u16) -> Vec<ClockTransition> {
        let dt = now_ms.saturating_sub(self.state.last_tick_ms).max(0);
        self.advance_clock_mark(now_ms);
        let mut out = Vec::new();

        match self.state.phase {
            ClockPhase::Countdown => {
                self.state.countdown_ms = (self.state.countdown_ms - dt).max(0);
                if self.state.countdown_ms == 0 {
                    self.state.phase = ClockPhase::Regulation;
                    self.state.remaining_ms = self.state.regulation_length_ms;
                    out.push(ClockTransition::RegulationStarted);
                }
            }
            ClockPhase::Regulation => {
                self.state.remaining_ms = (self.state.remaining_ms - dt).max(0);
                if self.state.remaining_ms == 0 {
                    if blue_score == orange_score {
                        self.state.phase = ClockPhase::OvertimeCountUp;
                        self.state.overtime_elapsed_ms = 0;
                        out.push(ClockTransition::OvertimeStarted);
                    } else {
                        self.state.phase = ClockPhase::PostMatch;
                        out.push(ClockTransition::MatchEnded);
                    }
                }
            }
            ClockPhase::OvertimeCountUp => {
                self.state.overtime_elapsed_ms = self.state.overtime_elapsed_ms.saturating_add(dt);
            }
            ClockPhase::PreMatch
            | ClockPhase::Paused
            | ClockPhase::Intermission
            | ClockPhase::PostMatch => {}
        }

        out
    }

    /// Register a goal. In overtime this ends the match immediately.
    pub fn goal(&mut self, scoring_side: Side, now_ms: i64) -> Vec<ClockTransition> {
        self.advance_clock_mark(now_ms);
        if self.state.phase == ClockPhase::OvertimeCountUp {
            self.state.phase = ClockPhase::PostMatch;
            vec![
                ClockTransition::OvertimeWinner {
                    side: scoring_side,
                },
                ClockTransition::MatchEnded,
            ]
        } else {
            Vec::new()
        }
    }

    /// Freeze the clock. Works from `COUNTDOWN`, `REGULATION` or `OVERTIME_COUNTUP`.
    pub fn pause(&mut self, now_ms: i64) -> Vec<ClockTransition> {
        match self.state.phase {
            ClockPhase::Countdown | ClockPhase::Regulation | ClockPhase::OvertimeCountUp => {
                self.state.paused_from = Some(self.state.phase);
                self.state.phase = ClockPhase::Paused;
                self.advance_clock_mark(now_ms);
                vec![ClockTransition::Paused]
            }
            _ => Vec::new(),
        }
    }

    /// Resume into the phase the clock was paused from.
    pub fn resume(&mut self, now_ms: i64) -> Vec<ClockTransition> {
        if self.state.phase == ClockPhase::Paused {
            self.state.phase = self
                .state
                .paused_from
                .take()
                .unwrap_or(ClockPhase::Regulation);
            self.advance_clock_mark(now_ms);
            vec![ClockTransition::Resumed]
        } else {
            Vec::new()
        }
    }

    /// Cut to intermission (used by Panic Standby and between games).
    pub fn start_intermission(&mut self, now_ms: i64) -> Vec<ClockTransition> {
        if self.state.phase == ClockPhase::Intermission {
            return Vec::new();
        }
        self.state.phase = ClockPhase::Intermission;
        self.state.paused_from = None;
        self.state.countdown_ms = 0;
        self.advance_clock_mark(now_ms);
        vec![ClockTransition::IntermissionStarted]
    }

    /// End the match outright.
    pub fn finish(&mut self, now_ms: i64) -> Vec<ClockTransition> {
        if self.state.phase == ClockPhase::PostMatch {
            return Vec::new();
        }
        self.state.phase = ClockPhase::PostMatch;
        self.state.paused_from = None;
        self.advance_clock_mark(now_ms);
        vec![ClockTransition::MatchEnded]
    }

    /// Producer manual override. Used when telemetry is stale or wrong.
    ///
    /// `remaining_seconds` sets the regulation clock. `overtime_seconds` sets
    /// the OT count-up. A regulation clock can never be left at 0:00: if no
    /// remaining time is given and the clock is empty, it resets to the full
    /// regulation length.
    pub fn manual_override(
        &mut self,
        phase: ClockPhase,
        remaining_seconds: Option<f64>,
        overtime_seconds: Option<f64>,
        now_ms: i64,
    ) -> Vec<ClockTransition> {
        self.state.phase = phase;
        self.state.paused_from = None;
        if let Some(secs) = remaining_seconds {
            let ms = (secs.max(0.0) * 1000.0).round() as i64;
            self.state.remaining_ms = ms.min(self.state.regulation_length_ms);
        }
        if let Some(secs) = overtime_seconds {
            self.state.overtime_elapsed_ms = (secs.max(0.0) * 1000.0).round() as i64;
        }
        if phase == ClockPhase::OvertimeCountUp {
            self.state.remaining_ms = 0;
        }
        if phase == ClockPhase::Regulation && self.state.remaining_ms <= 0 {
            // Regulation is never left at 0:00. Use PostMatch or OvertimeCountUp
            // to end a period; a regulation clock always has time on it.
            self.state.remaining_ms = self.state.regulation_length_ms;
        }
        self.state.manual_override = true;
        self.advance_clock_mark(now_ms);
        vec![ClockTransition::ManualOverride]
    }

    /// Reset to a fresh regulation period.
    pub fn reset_regulation(
        &mut self,
        now_ms: i64,
        regulation_length_seconds: Option<u32>,
    ) -> Vec<ClockTransition> {
        if let Some(secs) = regulation_length_seconds {
            self.state.regulation_length_ms = (secs as i64).saturating_mul(1000);
        }
        self.state.phase = ClockPhase::Regulation;
        self.state.remaining_ms = self.state.regulation_length_ms;
        self.state.overtime_elapsed_ms = 0;
        self.state.countdown_ms = 0;
        self.state.paused_from = None;
        self.state.manual_override = false;
        self.advance_clock_mark(now_ms);
        vec![ClockTransition::Reset, ClockTransition::RegulationStarted]
    }

    /// Re-anchor the time mark without ever moving it backwards.
    fn advance_clock_mark(&mut self, now_ms: i64) {
        if now_ms > self.state.last_tick_ms {
            self.state.last_tick_ms = now_ms;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regulation_counts_down_deterministically() {
        let mut fsm = ClockStateMachine::new(300, 0);
        assert_eq!(fsm.phase(), ClockPhase::PreMatch);
        assert_eq!(fsm.clock_display(), "5:00");

        assert_eq!(fsm.begin_countdown(1_000, 3), vec![ClockTransition::CountdownStarted]);
        assert_eq!(fsm.phase(), ClockPhase::Countdown);
        assert_eq!(fsm.clock_display(), "0:03");

        // 2.5s into the countdown: still counting.
        assert!(fsm.tick(3_500, 0, 0).is_empty());
        assert_eq!(fsm.clock_display(), "0:01");

        // Countdown completes at t=4s -> regulation starts with full clock.
        assert_eq!(fsm.tick(4_000, 0, 0), vec![ClockTransition::RegulationStarted]);
        assert_eq!(fsm.phase(), ClockPhase::Regulation);
        assert_eq!(fsm.state().remaining_ms, 300_000);

        // 10 seconds later.
        assert!(fsm.tick(14_000, 1, 0).is_empty());
        assert_eq!(fsm.state().remaining_ms, 290_000);
        assert_eq!(fsm.clock_display(), "4:50");
    }

    #[test]
    fn zero_tie_enters_overtime_count_up() {
        let mut fsm = ClockStateMachine::new(60, 0);
        fsm.reset_regulation(0, None);
        // 65 seconds after start, the clock has passed 0:00 while tied.
        let transitions = fsm.tick(65_000, 2, 2);
        assert_eq!(transitions, vec![ClockTransition::OvertimeStarted]);
        assert_eq!(fsm.phase(), ClockPhase::OvertimeCountUp);
        assert_eq!(fsm.state().remaining_ms, 0);
        assert_eq!(fsm.state().overtime_elapsed_ms, 0);
        assert_eq!(fsm.clock_display(), "+0:00");
        assert_eq!(fsm.phase().as_str(), "OVERTIME_COUNTUP");

        // Count up, never down.
        assert!(fsm.tick(82_000, 2, 2).is_empty());
        assert_eq!(fsm.state().overtime_elapsed_ms, 17_000);
        assert_eq!(fsm.clock_display(), "+0:17");
    }

    #[test]
    fn zero_with_lead_ends_match() {
        let mut fsm = ClockStateMachine::new(60, 0);
        fsm.reset_regulation(0, None);
        let transitions = fsm.tick(61_000, 3, 1);
        assert_eq!(transitions, vec![ClockTransition::MatchEnded]);
        assert_eq!(fsm.phase(), ClockPhase::PostMatch);
        // Post match never changes on ticks.
        assert!(fsm.tick(120_000, 3, 1).is_empty());
        assert_eq!(fsm.phase(), ClockPhase::PostMatch);
    }

    #[test]
    fn overtime_goal_ends_match_with_winner() {
        let mut fsm = ClockStateMachine::new(60, 0);
        fsm.reset_regulation(0, None);
        fsm.tick(60_000, 1, 1);
        assert_eq!(fsm.phase(), ClockPhase::OvertimeCountUp);
        fsm.tick(75_000, 1, 1);

        let transitions = fsm.goal(Side::Orange, 76_000);
        assert_eq!(
            transitions,
            vec![
                ClockTransition::OvertimeWinner { side: Side::Orange },
                ClockTransition::MatchEnded
            ]
        );
        assert_eq!(fsm.phase(), ClockPhase::PostMatch);
        assert_eq!(fsm.state().overtime_elapsed_ms, 15_000);
    }

    #[test]
    fn regulation_goal_does_not_change_phase() {
        let mut fsm = ClockStateMachine::new(60, 0);
        fsm.reset_regulation(0, None);
        assert!(fsm.goal(Side::Blue, 5_000).is_empty());
        assert_eq!(fsm.phase(), ClockPhase::Regulation);
    }

    #[test]
    fn pause_and_resume_preserve_regulation_clock() {
        let mut fsm = ClockStateMachine::new(120, 0);
        fsm.reset_regulation(0, None);
        fsm.tick(10_000, 0, 0);
        assert_eq!(fsm.state().remaining_ms, 110_000);

        assert_eq!(fsm.pause(20_000), vec![ClockTransition::Paused]);
        assert_eq!(fsm.phase(), ClockPhase::Paused);
        // Paused before the tick at 20s: 110s remain and stay frozen.
        assert!(fsm.tick(200_000, 0, 0).is_empty());
        assert_eq!(fsm.state().remaining_ms, 110_000);
        assert_eq!(fsm.clock_display(), "1:50");

        assert_eq!(fsm.resume(200_000), vec![ClockTransition::Resumed]);
        assert_eq!(fsm.phase(), ClockPhase::Regulation);
        fsm.tick(205_000, 0, 0);
        assert_eq!(fsm.state().remaining_ms, 105_000);
    }

    #[test]
    fn pause_and_resume_preserve_overtime() {
        let mut fsm = ClockStateMachine::new(60, 0);
        fsm.reset_regulation(0, None);
        fsm.tick(60_000, 1, 1);
        fsm.tick(70_000, 1, 1);
        assert_eq!(fsm.phase(), ClockPhase::OvertimeCountUp);
        assert_eq!(fsm.pause(71_000), vec![ClockTransition::Paused]);
        assert!(fsm.state().is_overtime());
        assert_eq!(fsm.clock_display(), "+0:10");
        assert!(fsm.tick(100_000, 1, 1).is_empty());
        assert_eq!(fsm.state().overtime_elapsed_ms, 10_000);
        assert_eq!(fsm.resume(100_000), vec![ClockTransition::Resumed]);
        assert_eq!(fsm.phase(), ClockPhase::OvertimeCountUp);
        fsm.tick(105_000, 1, 1);
        assert_eq!(fsm.state().overtime_elapsed_ms, 15_000);
    }

    #[test]
    fn pause_is_ignored_in_pre_match_and_post_match() {
        let mut fsm = ClockStateMachine::new(60, 0);
        assert!(fsm.pause(1_000).is_empty());
        assert_eq!(fsm.phase(), ClockPhase::PreMatch);
        fsm.finish(2_000);
        assert!(fsm.pause(3_000).is_empty());
        assert_eq!(fsm.phase(), ClockPhase::PostMatch);
    }

    #[test]
    fn manual_override_sets_phase_and_clock() {
        let mut fsm = ClockStateMachine::new(300, 0);
        fsm.reset_regulation(0, None);
        let transitions = fsm.manual_override(ClockPhase::Regulation, Some(42.0), None, 1_000);
        assert_eq!(transitions, vec![ClockTransition::ManualOverride]);
        assert_eq!(fsm.phase(), ClockPhase::Regulation);
        assert_eq!(fsm.state().remaining_ms, 42_000);
        assert!(fsm.state().manual_override);
        assert_eq!(fsm.clock_display(), "0:42");

        // Override to OT count-up with an elapsed time.
        fsm.manual_override(ClockPhase::OvertimeCountUp, None, Some(17.0), 2_000);
        assert_eq!(fsm.clock_display(), "+0:17");
        assert_eq!(fsm.state().remaining_ms, 0);
    }

    #[test]
    fn manual_regulation_override_never_sticks_at_zero() {
        let mut fsm = ClockStateMachine::new(300, 0);
        fsm.manual_override(ClockPhase::Regulation, Some(0.0), None, 1_000);
        // Setting 0:00 in regulation with no remaining time resets to full length.
        assert_eq!(fsm.state().remaining_ms, 300_000);
        assert_eq!(fsm.clock_display(), "5:00");
    }

    #[test]
    fn regulation_never_stays_at_zero_after_tick() {
        let mut fsm = ClockStateMachine::new(30, 0);
        fsm.reset_regulation(0, None);
        for t in (0..=40).map(|s| s * 1000) {
            fsm.tick(t, 1, 1);
            let s = fsm.state();
            if s.phase == ClockPhase::Regulation {
                assert!(s.remaining_ms > 0, "regulation stuck at 0:00 at t={t}");
            }
        }
        assert_eq!(fsm.phase(), ClockPhase::OvertimeCountUp);
    }

    #[test]
    fn backwards_timestamps_do_not_add_time() {
        let mut fsm = ClockStateMachine::new(60, 1_000);
        fsm.reset_regulation(10_000, None);
        fsm.tick(15_000, 0, 0);
        assert_eq!(fsm.state().remaining_ms, 55_000);
        fsm.tick(12_000, 0, 0);
        assert_eq!(fsm.state().remaining_ms, 55_000);
        assert_eq!(fsm.state().last_tick_ms, 15_000);
    }

    #[test]
    fn intermission_then_next_game_restarts_clock() {
        let mut fsm = ClockStateMachine::new(300, 0);
        fsm.reset_regulation(0, None);
        fsm.tick(200_000, 3, 1);
        assert_eq!(
            fsm.start_intermission(200_000),
            vec![ClockTransition::IntermissionStarted]
        );
        assert_eq!(fsm.phase(), ClockPhase::Intermission);
        // Starting intermission twice is a no-op.
        assert!(fsm.start_intermission(201_000).is_empty());

        assert_eq!(
            fsm.begin_countdown(210_000, 5),
            vec![ClockTransition::CountdownStarted]
        );
        assert_eq!(fsm.phase(), ClockPhase::Countdown);
        assert_eq!(fsm.state().remaining_ms, 300_000);
        fsm.tick(215_000, 0, 0);
        assert_eq!(fsm.phase(), ClockPhase::Regulation);
        assert_eq!(fsm.state().remaining_ms, 300_000);
        assert!(!fsm.state().manual_override);
    }

    #[test]
    fn state_round_trips_through_json() {
        let mut fsm = ClockStateMachine::new(300, 0);
        fsm.reset_regulation(0, None);
        fsm.tick(5_000, 0, 0);
        fsm.pause(6_000);
        let json = serde_json::to_string(fsm.state()).unwrap();
        let back: ClockState = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, fsm.state());
        assert_eq!(back.phase, ClockPhase::Paused);
    }
}
