//! Core canonical types shared by every Habiff Cast subsystem.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::clock::{ClockPhase, ClockState};

/// Current wall-clock time in Unix milliseconds.
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Validation error for canonical schema objects.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    #[error("invalid field `{field}`: {reason}")]
    Invalid { field: &'static str, reason: String },
}

impl SchemaError {
    pub fn invalid(field: &'static str, reason: impl Into<String>) -> Self {
        SchemaError::Invalid {
            field,
            reason: reason.into(),
        }
    }
}

/// Which side of a match a team or player is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Blue,
    Orange,
}

impl Side {
    pub fn other(self) -> Self {
        match self {
            Side::Blue => Side::Orange,
            Side::Orange => Side::Blue,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Side::Blue => "blue",
            Side::Orange => "orange",
        }
    }
}

/// Game title an adapter normalizes into the canonical schema.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GameKind {
    RocketLeague,
    Cs2,
    Lol,
    Manual,
    Other(String),
}

impl GameKind {
    pub fn label(&self) -> &str {
        match self {
            GameKind::RocketLeague => "Rocket League",
            GameKind::Cs2 => "CS2",
            GameKind::Lol => "League of Legends",
            GameKind::Manual => "Manual Deck",
            GameKind::Other(name) => name.as_str(),
        }
    }

    pub fn parse(input: &str) -> GameKind {
        let normalized = input.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        match normalized.as_str() {
            "rocket_league" | "rl" => GameKind::RocketLeague,
            "cs2" => GameKind::Cs2,
            "lol" | "league_of_legends" => GameKind::Lol,
            "manual" | "manual_deck" => GameKind::Manual,
            "" => GameKind::Manual,
            _ => GameKind::Other(input.trim().to_string()),
        }
    }
}

/// Returns true when `value` is a `#RRGGBB` hex color.
pub fn is_valid_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Official, locked team identity. Stored in SQLite and D1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamIdentity {
    pub id: String,
    pub name: String,
    /// 2-4 character uppercase tag shown in compact scorebugs.
    pub tag: String,
    /// `#RRGGBB` primary color.
    pub primary_color: String,
    /// `#RRGGBB` secondary color.
    pub secondary_color: String,
    #[serde(default)]
    pub logo_url: Option<String>,
}

impl TeamIdentity {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        tag: impl Into<String>,
        primary_color: impl Into<String>,
        secondary_color: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            tag: tag.into().to_uppercase(),
            primary_color: primary_color.into(),
            secondary_color: secondary_color.into(),
            logo_url: None,
        }
    }

    pub fn with_logo(mut self, logo_url: impl Into<String>) -> Self {
        self.logo_url = Some(logo_url.into());
        self
    }

    /// Normalized uppercase tag (max 4 chars).
    pub fn normalized_tag(&self) -> String {
        self.tag.trim().to_uppercase()
    }

    pub fn validate(&self) -> Result<(), SchemaError> {
        if self.id.trim().is_empty() {
            return Err(SchemaError::invalid("team.id", "must not be empty"));
        }
        if self.name.trim().is_empty() {
            return Err(SchemaError::invalid("team.name", "must not be empty"));
        }
        let tag = self.normalized_tag();
        if tag.len() < 2 || tag.len() > 4 || !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(SchemaError::invalid(
                "team.tag",
                "must be 2-4 alphanumeric characters",
            ));
        }
        if !is_valid_hex_color(&self.primary_color) {
            return Err(SchemaError::invalid(
                "team.primary_color",
                "must be a #RRGGBB hex color",
            ));
        }
        if !is_valid_hex_color(&self.secondary_color) {
            return Err(SchemaError::invalid(
                "team.secondary_color",
                "must be a #RRGGBB hex color",
            ));
        }
        Ok(())
    }
}

/// Number of game wins needed to win a series of `best_of` games.
pub fn wins_needed(best_of: u8) -> u8 {
    (best_of / 2).saturating_add(1)
}

/// Pre-match Roster Lock. The immutable source of truth for a match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RosterLockManifest {
    pub league_id: String,
    pub season_id: String,
    pub match_id: String,
    pub blue: TeamIdentity,
    pub orange: TeamIdentity,
    pub best_of: u8,
    #[serde(default)]
    pub series_blue_wins: u8,
    #[serde(default)]
    pub series_orange_wins: u8,
    pub locked_at_ms: i64,
}

impl RosterLockManifest {
    pub fn new(
        league_id: impl Into<String>,
        season_id: impl Into<String>,
        match_id: impl Into<String>,
        blue: TeamIdentity,
        orange: TeamIdentity,
        best_of: u8,
        locked_at_ms: i64,
    ) -> Self {
        Self {
            league_id: league_id.into(),
            season_id: season_id.into(),
            match_id: match_id.into(),
            blue,
            orange,
            best_of,
            series_blue_wins: 0,
            series_orange_wins: 0,
            locked_at_ms,
        }
    }

    pub fn validate(&self) -> Result<(), SchemaError> {
        if self.league_id.trim().is_empty() {
            return Err(SchemaError::invalid("league_id", "must not be empty"));
        }
        if self.season_id.trim().is_empty() {
            return Err(SchemaError::invalid("season_id", "must not be empty"));
        }
        if self.match_id.trim().is_empty() {
            return Err(SchemaError::invalid("match_id", "must not be empty"));
        }
        if !matches!(self.best_of, 1 | 3 | 5 | 7) {
            return Err(SchemaError::invalid(
                "best_of",
                "must be one of 1, 3, 5 or 7",
            ));
        }
        let needed = wins_needed(self.best_of) as u16;
        if self.series_blue_wins as u16 >= needed || self.series_orange_wins as u16 >= needed {
            return Err(SchemaError::invalid(
                "series_wins",
                "a team already has enough wins to end the series",
            ));
        }
        self.blue.validate()?;
        self.orange.validate()?;
        if self.blue.id == self.orange.id {
            return Err(SchemaError::invalid(
                "orange.id",
                "blue and orange teams must differ",
            ));
        }
        Ok(())
    }

    /// Team identity for a side.
    pub fn team(&self, side: Side) -> &TeamIdentity {
        match side {
            Side::Blue => &self.blue,
            Side::Orange => &self.orange,
        }
    }

    /// Series score as `(blue_wins, orange_wins)`.
    pub fn series_score(&self) -> (u8, u8) {
        (self.series_blue_wins, self.series_orange_wins)
    }

    /// True when either team can close out the series with one more game win.
    pub fn is_match_point(&self) -> bool {
        let needed = wins_needed(self.best_of);
        self.series_blue_wins + 1 >= needed || self.series_orange_wins + 1 >= needed
    }
}

/// Telemetry adapter health. `Degraded` unlocks manual producer control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdapterHealth {
    Healthy,
    Degraded,
    Disconnected,
    ManualOverride,
}

/// Per-player telemetry normalized from any game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlayerTelemetry {
    pub name: String,
    pub side: Side,
    #[serde(default)]
    pub score: u32,
    #[serde(default)]
    pub goals: u32,
    #[serde(default)]
    pub assists: u32,
    #[serde(default)]
    pub saves: u32,
    #[serde(default)]
    pub shots: u32,
    #[serde(default)]
    pub demos: u32,
    /// Boost amount 0-100 (Rocket League). `None` for games without boost.
    #[serde(default)]
    pub boost: Option<u8>,
    #[serde(default)]
    pub is_supersonic: bool,
}

impl PlayerTelemetry {
    pub fn new(name: impl Into<String>, side: Side) -> Self {
        Self {
            name: name.into(),
            side,
            score: 0,
            goals: 0,
            assists: 0,
            saves: 0,
            shots: 0,
            demos: 0,
            boost: None,
            is_supersonic: false,
        }
    }

    /// Clamp boost into 0-100 if present.
    pub fn normalized(mut self) -> Self {
        self.boost = self.boost.map(|b| b.min(100));
        self
    }
}

/// Roll-up of one broadcasted match: the single state object used by the
/// Director UI, overlays, and cloud sync.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatchState {
    pub match_id: String,
    pub game: GameKind,
    /// Observer feed identifier, for example `srt://observer-01`.
    pub source: String,
    pub blue: TeamIdentity,
    pub orange: TeamIdentity,
    #[serde(default)]
    pub blue_score: u16,
    #[serde(default)]
    pub orange_score: u16,
    pub best_of: u8,
    #[serde(default)]
    pub series_blue_wins: u8,
    #[serde(default)]
    pub series_orange_wins: u8,
    pub clock: ClockState,
    pub heat: crate::heat::RedZoneHeatScore,
    #[serde(default)]
    pub players: Vec<PlayerTelemetry>,
    #[serde(default)]
    pub roster_locked: bool,
    #[serde(default = "default_health")]
    pub adapter_health: AdapterHealth,
    #[serde(default)]
    pub last_telemetry_ms: Option<i64>,
    pub updated_at_ms: i64,
}

fn default_health() -> AdapterHealth {
    AdapterHealth::Healthy
}

impl MatchState {
    /// Build a fresh pre-match state. Heat is computed right away.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        match_id: impl Into<String>,
        game: GameKind,
        source: impl Into<String>,
        blue: TeamIdentity,
        orange: TeamIdentity,
        best_of: u8,
        regulation_length_seconds: u32,
        now_ms: i64,
    ) -> Self {
        let mut state = Self {
            match_id: match_id.into(),
            game,
            source: source.into(),
            blue,
            orange,
            blue_score: 0,
            orange_score: 0,
            best_of,
            series_blue_wins: 0,
            series_orange_wins: 0,
            clock: crate::clock::ClockStateMachine::new(regulation_length_seconds, now_ms)
                .into_state(),
            heat: crate::heat::RedZoneHeatScore::zero(),
            players: Vec::new(),
            roster_locked: false,
            adapter_health: AdapterHealth::Healthy,
            last_telemetry_ms: None,
            updated_at_ms: now_ms,
        };
        state.recompute_heat();
        state
    }

    /// Team identity for a side, from the locked roster or default placeholder.
    pub fn team(&self, side: Side) -> &TeamIdentity {
        match side {
            Side::Blue => &self.blue,
            Side::Orange => &self.orange,
        }
    }

    /// Score for a side.
    pub fn score(&self, side: Side) -> u16 {
        match side {
            Side::Blue => self.blue_score,
            Side::Orange => self.orange_score,
        }
    }

    /// Add a point to a side and return the new score.
    pub fn add_score(&mut self, side: Side, points: u16) -> u16 {
        match side {
            Side::Blue => {
                self.blue_score = self.blue_score.saturating_add(points);
                self.blue_score
            }
            Side::Orange => {
                self.orange_score = self.orange_score.saturating_add(points);
                self.orange_score
            }
        }
    }

    /// Set the score for a side.
    pub fn set_score(&mut self, side: Side, value: u16) {
        match side {
            Side::Blue => self.blue_score = value,
            Side::Orange => self.orange_score = value,
        }
    }

    /// Recompute and cache the RedZone Heat Score.
    pub fn recompute_heat(&mut self) {
        self.heat = crate::heat::compute_heat(self);
    }

    /// Record a fresh telemetry packet: clears staleness and refreshes heat.
    pub fn record_telemetry(&mut self, now_ms: i64) {
        self.last_telemetry_ms = Some(now_ms);
        self.adapter_health = AdapterHealth::Healthy;
        self.updated_at_ms = now_ms;
        self.recompute_heat();
    }

    /// Stale-heartbeat protection. If no telemetry arrived for more than
    /// `stale_after_ms`, mark the adapter `Degraded`. Score, roster and clock
    /// are preserved and manual override is unlocked. Returns true if stale.
    pub fn check_stale(&mut self, now_ms: i64, stale_after_ms: i64) -> bool {
        if let Some(last) = self.last_telemetry_ms {
            if now_ms.saturating_sub(last) > stale_after_ms {
                if self.adapter_health != AdapterHealth::ManualOverride {
                    self.adapter_health = AdapterHealth::Degraded;
                }
                self.updated_at_ms = now_ms;
                return true;
            }
            if self.adapter_health == AdapterHealth::Degraded {
                self.adapter_health = AdapterHealth::Healthy;
            }
        }
        false
    }

    /// True when the producer is allowed to drive the clock manually.
    pub fn manual_control_unlocked(&self) -> bool {
        matches!(
            self.adapter_health,
            AdapterHealth::Degraded | AdapterHealth::Disconnected | AdapterHealth::ManualOverride
        )
    }

    /// The team name to show on overlays. When the roster is locked, the
    /// official locked name always wins over the raw in-game lobby string.
    pub fn resolve_team_name(&self, side: Side, raw_lobby_name: Option<&str>) -> String {
        let locked = self.team(side);
        if self.roster_locked {
            locked.name.clone()
        } else {
            match raw_lobby_name.map(str::trim) {
                Some(raw) if !raw.is_empty() => raw.to_string(),
                _ => locked.name.clone(),
            }
        }
    }

    /// True while the clock is running (not paused, not pre/post match).
    pub fn is_clock_live(&self) -> bool {
        matches!(
            self.clock.phase,
            ClockPhase::Countdown | ClockPhase::Regulation | ClockPhase::OvertimeCountUp
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(id: &str, name: &str, tag: &str) -> TeamIdentity {
        TeamIdentity::new(id, name, tag, "#38BDF8", "#0C0C0F")
    }

    #[test]
    fn wins_needed_for_series_formats() {
        assert_eq!(wins_needed(1), 1);
        assert_eq!(wins_needed(3), 2);
        assert_eq!(wins_needed(5), 3);
        assert_eq!(wins_needed(7), 4);
    }

    #[test]
    fn team_validation_rejects_bad_values() {
        assert!(team("t1", "Obsidian", "OBS").validate().is_ok());
        assert!(TeamIdentity::new("t1", "X", "x", "#38BDF8", "#0C0C0F")
            .validate()
            .is_err());
        assert!(TeamIdentity::new("t1", "Team", "TOOLONG", "#38BDF8", "#0C0C0F")
            .validate()
            .is_err());
        assert!(TeamIdentity::new("t1", "Team", "T1!", "#38BDF8", "#0C0C0F")
            .validate()
            .is_err());
        assert!(TeamIdentity::new("t1", "Team", "T1", "blue", "#0C0C0F")
            .validate()
            .is_err());
        assert!(TeamIdentity::new("", "Team", "T1", "#38BDF8", "#0C0C0F")
            .validate()
            .is_err());
    }

    #[test]
    fn roster_lock_validation() {
        let mut manifest = RosterLockManifest::new(
            "league-1",
            "season-1",
            "match-1",
            team("t1", "Obsidian", "OBS"),
            team("t2", "Apex Nova", "APX"),
            5,
            1_000,
        );
        assert!(manifest.validate().is_ok());
        assert!(manifest.is_match_point() == false);
        manifest.series_blue_wins = 2;
        assert!(manifest.is_match_point());
        manifest.series_blue_wins = 3;
        assert!(manifest.validate().is_err());
        manifest.series_blue_wins = 0;
        manifest.best_of = 4;
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn stale_heartbeat_preserves_score_and_unlocks_manual() {
        let mut state = MatchState::new(
            "m1",
            GameKind::RocketLeague,
            "srt://observer-01",
            team("t1", "Obsidian", "OBS"),
            team("t2", "Apex Nova", "APX"),
            5,
            300,
            1_000,
        );
        state.blue_score = 3;
        state.orange_score = 1;
        state.record_telemetry(1_000);
        assert!(!state.manual_control_unlocked());

        // Exactly 3s is not stale yet; >3s is stale.
        assert!(!state.check_stale(4_000, 3_000));
        assert!(state.check_stale(4_001, 3_000));
        assert_eq!(state.adapter_health, AdapterHealth::Degraded);
        assert_eq!(state.blue_score, 3);
        assert_eq!(state.orange_score, 1);
        assert!(state.manual_control_unlocked());
        assert_eq!(state.blue.name, "Obsidian");

        // Fresh telemetry restores health.
        state.record_telemetry(4_100);
        assert_eq!(state.adapter_health, AdapterHealth::Healthy);
        assert!(!state.manual_control_unlocked());
    }

    #[test]
    fn roster_lock_overrides_raw_lobby_names() {
        let mut state = MatchState::new(
            "m1",
            GameKind::RocketLeague,
            "srt://observer-01",
            team("t1", "Obsidian", "OBS"),
            team("t2", "Apex Nova", "APX"),
            5,
            300,
            1_000,
        );
        // Unlocked: raw lobby string is shown.
        assert_eq!(state.resolve_team_name(Side::Blue, Some("xX_dirty_lobby_Xx")), "xX_dirty_lobby_Xx");
        let manifest = RosterLockManifest::new(
            "league-1",
            "season-1",
            "m1",
            team("t1", "Obsidian", "OBS"),
            team("t2", "Apex Nova", "APX"),
            5,
            1_000,
        );
        manifest.apply_to(&mut state).unwrap();
        assert!(state.roster_locked);
        assert_eq!(state.resolve_team_name(Side::Blue, Some("xX_dirty_lobby_Xx")), "Obsidian");
        assert_eq!(state.resolve_team_name(Side::Orange, Some("other dirty name")), "Apex Nova");
    }

    #[test]
    fn score_helpers_work() {
        let mut state = MatchState::new(
            "m1",
            GameKind::Cs2,
            "srt://observer-02",
            team("t1", "Kinetic", "KIN"),
            team("t2", "Frostbite", "FRB"),
            3,
            115,
            0,
        );
        assert_eq!(state.add_score(Side::Blue, 11), 11);
        assert_eq!(state.score(Side::Blue), 11);
        state.set_score(Side::Orange, 9);
        assert_eq!(state.score(Side::Orange), 9);
    }

    #[test]
    fn game_kind_parsing() {
        assert_eq!(GameKind::parse("Rocket League"), GameKind::RocketLeague);
        assert_eq!(GameKind::parse("cs2"), GameKind::Cs2);
        assert_eq!(GameKind::parse("LoL"), GameKind::Lol);
        assert_eq!(GameKind::parse("manual"), GameKind::Manual);
        assert_eq!(
            GameKind::parse("Valorant"),
            GameKind::Other("Valorant".to_string())
        );
    }
}
