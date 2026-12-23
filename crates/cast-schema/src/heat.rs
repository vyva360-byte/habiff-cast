//! RedZone Heat Score: a 0-100 ranking signal for concurrent matches.
//!
//! The score is advisory only. It drives tile sorting, ticker order and
//! producer alerts. It never switches OBS Program by itself.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::clock::ClockPhase;
use crate::types::{wins_needed, MatchState};

/// Heat band used for color coding (red / amber / muted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HeatLevel {
    Low,
    Med,
    High,
}

pub const HIGH_THRESHOLD: u8 = 70;
pub const MED_THRESHOLD: u8 = 40;

/// Heat score with its band and human-readable reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RedZoneHeatScore {
    pub score: u8,
    pub level: HeatLevel,
    pub reasons: Vec<String>,
}

impl RedZoneHeatScore {
    pub fn zero() -> Self {
        Self {
            score: 0,
            level: HeatLevel::Low,
            reasons: Vec::new(),
        }
    }

    /// True when the score is in the High band (flashing Amber on deck keys).
    pub fn is_hot(&self) -> bool {
        self.level == HeatLevel::High
    }
}

/// Convert a raw score into its band.
pub fn heat_level(score: u8) -> HeatLevel {
    if score >= HIGH_THRESHOLD {
        HeatLevel::High
    } else if score >= MED_THRESHOLD {
        HeatLevel::Med
    } else {
        HeatLevel::Low
    }
}

/// Compute the deterministic RedZone Heat Score for a match.
///
/// Components:
/// - Closeness: tied 30, one-goal game 26, two-goal game 18, three-goal game 8.
/// - Clock pressure: late (<=25% left) 25, second half (<=50%) 15, <=75% 8.
/// - Overtime: +20 plus clock pressure +25; tied overtime adds sudden death +10.
/// - Clutch window: <=30s left and one-goal game or tied adds +15.
/// - Series pressure: either team at match point +10; both +15.
/// - Pre-match / post-match = 0; intermission / countdown = 5.
pub fn compute_heat(state: &MatchState) -> RedZoneHeatScore {
    let phase = state.clock.phase;

    if matches!(phase, ClockPhase::PostMatch | ClockPhase::PreMatch) {
        return RedZoneHeatScore {
            score: 0,
            level: HeatLevel::Low,
            reasons: vec![if phase == ClockPhase::PostMatch {
                "match ended".to_string()
            } else {
                "pre-match".to_string()
            }],
        };
    }
    if matches!(phase, ClockPhase::Intermission | ClockPhase::Countdown) {
        return RedZoneHeatScore {
            score: 5,
            level: HeatLevel::Low,
            reasons: vec!["between games".to_string()],
        };
    }

    let mut score: i32 = 0;
    let mut reasons: Vec<String> = Vec::new();

    let diff = state.blue_score.abs_diff(state.orange_score);
    let closeness = match diff {
        0 => 30,
        1 => 26,
        2 => 18,
        3 => 8,
        _ => 0,
    };
    if closeness > 0 {
        score += closeness;
        reasons.push(
            match diff {
                0 => "tied score",
                1 => "one-goal game",
                2 => "two-goal game",
                _ => "close score",
            }
            .to_string(),
        );
    }

    // Paused keeps the clock context of the phase it paused from.
    let effective = if phase == ClockPhase::Paused {
        state.clock.paused_from.unwrap_or(ClockPhase::Regulation)
    } else {
        phase
    };

    if effective == ClockPhase::OvertimeCountUp {
        score += 20;
        score += 25;
        reasons.push("overtime".to_string());
        reasons.push("clock pressure".to_string());
        if diff == 0 {
            score += 10;
            reasons.push("sudden death".to_string());
        }
    } else {
        let length = state.clock.regulation_length_ms.max(1);
        let fraction_left = state.clock.remaining_ms.max(0) as f64 / length as f64;
        if fraction_left <= 0.25 {
            score += 25;
            reasons.push("late clock".to_string());
        } else if fraction_left <= 0.5 {
            score += 15;
            reasons.push("second half".to_string());
        } else if fraction_left <= 0.75 {
            score += 8;
            reasons.push("mid game".to_string());
        }
        if state.clock.remaining_ms <= 30_000 && diff <= 1 {
            score += 15;
            reasons.push("clutch window".to_string());
        }
    }

    let needed = wins_needed(state.best_of) as i32;
    let blue_wins = state.series_blue_wins as i32;
    let orange_wins = state.series_orange_wins as i32;
    let blue_point = blue_wins + 1 >= needed;
    let orange_point = orange_wins + 1 >= needed;
    if blue_point && orange_point {
        score += 15;
        reasons.push("winner-takes-series".to_string());
    } else if blue_point || orange_point {
        score += 10;
        reasons.push("series match point".to_string());
    }

    let score = score.clamp(0, 100) as u8;
    RedZoneHeatScore {
        score,
        level: heat_level(score),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ClockStateMachine;
    use crate::types::{GameKind, Side, TeamIdentity};

    fn state(best_of: u8) -> MatchState {
        MatchState::new(
            "m1",
            GameKind::RocketLeague,
            "srt://observer-01",
            TeamIdentity::new("t1", "Obsidian", "OBS", "#38BDF8", "#0C0C0F"),
            TeamIdentity::new("t2", "Apex Nova", "APX", "#FF8A3D", "#0C0C0F"),
            best_of,
            300,
            0,
        )
    }

    #[test]
    fn pre_match_and_post_match_are_cold() {
        let mut s = state(5);
        assert_eq!(s.heat.score, 0);
        assert_eq!(s.heat.level, HeatLevel::Low);
        s.clock = ClockStateMachine::new(300, 0).into_state();
        s.clock.phase = ClockPhase::PostMatch;
        s.recompute_heat();
        assert_eq!(s.heat.score, 0);
    }

    #[test]
    fn blowout_early_is_low() {
        let mut s = state(5);
        s.clock = ClockStateMachine::new(300, 0).into_state();
        s.clock.phase = ClockPhase::Regulation;
        s.blue_score = 5;
        s.orange_score = 0;
        s.recompute_heat();
        assert_eq!(s.heat.score, 0);
        assert_eq!(s.heat.level, HeatLevel::Low);
    }

    #[test]
    fn close_late_regulation_is_high() {
        // Matches the blueprint simulator tile: 2-2 with 0:24 left.
        let mut s = state(5);
        s.clock = ClockStateMachine::new(300, 0).into_state();
        s.clock.phase = ClockPhase::Regulation;
        s.clock.remaining_ms = 24_000;
        s.blue_score = 2;
        s.orange_score = 2;
        s.recompute_heat();
        assert_eq!(s.heat.score, 70);
        assert_eq!(s.heat.level, HeatLevel::High);
        assert!(s.heat.is_hot());
        assert!(s.heat.reasons.iter().any(|r| r == "clutch window"));
    }

    #[test]
    fn one_goal_second_half_is_medium() {
        let mut s = state(5);
        s.clock = ClockStateMachine::new(300, 0).into_state();
        s.clock.phase = ClockPhase::Regulation;
        s.clock.remaining_ms = 150_000;
        s.blue_score = 1;
        s.orange_score = 0;
        s.recompute_heat();
        assert_eq!(s.heat.score, 41);
        assert_eq!(s.heat.level, HeatLevel::Med);
    }

    #[test]
    fn tied_overtime_is_high_and_capped() {
        let mut s = state(5);
        s.clock = ClockStateMachine::new(300, 0).into_state();
        s.clock.phase = ClockPhase::OvertimeCountUp;
        s.clock.remaining_ms = 0;
        s.clock.overtime_elapsed_ms = 17_000;
        s.blue_score = 2;
        s.orange_score = 2;
        s.series_blue_wins = 2;
        s.series_orange_wins = 2;
        s.recompute_heat();
        assert_eq!(s.heat.score, 100);
        assert_eq!(s.heat.level, HeatLevel::High);
        assert!(s.heat.reasons.iter().any(|r| r == "sudden death"));
        assert!(s.heat.reasons.iter().any(|r| r == "winner-takes-series"));
        assert!(s.heat.score <= 100);
    }

    #[test]
    fn series_match_point_adds_pressure() {
        let mut base = state(5);
        base.clock = ClockStateMachine::new(300, 0).into_state();
        base.clock.phase = ClockPhase::Regulation;
        base.clock.remaining_ms = 120_000;
        base.blue_score = 1;
        base.orange_score = 1;
        base.recompute_heat();
        let without = base.heat.score;
        base.series_blue_wins = 2;
        base.recompute_heat();
        assert_eq!(base.heat.score, without + 10);
        assert!(base.heat.reasons.iter().any(|r| r == "series match point"));
    }

    #[test]
    fn paused_overtime_keeps_heat_context() {
        let mut s = state(5);
        s.clock = ClockStateMachine::new(300, 0).into_state();
        s.clock.phase = ClockPhase::Paused;
        s.clock.paused_from = Some(ClockPhase::OvertimeCountUp);
        s.clock.remaining_ms = 0;
        s.blue_score = 1;
        s.orange_score = 1;
        s.recompute_heat();
        assert_eq!(s.heat.score, 85);
        assert_eq!(s.heat.level, HeatLevel::High);
    }

    #[test]
    fn overtime_score_uses_goal_side_helper() {
        // Guard: Side import is used and score setter is deterministic.
        let mut s = state(5);
        s.set_score(Side::Blue, 4);
        assert_eq!(s.blue_score, 4);
    }
}
