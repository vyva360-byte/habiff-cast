//! Roster Lock: official team identity overrides dirty in-game lobby strings.

use crate::types::{MatchState, RosterLockManifest, SchemaError, Side};

impl RosterLockManifest {
    /// Apply this manifest to a match state. The locked team identities,
    /// series format and series score replace whatever the match had.
    /// Scores and clock are preserved when re-locking a live match.
    pub fn apply_to(&self, state: &mut MatchState) -> Result<(), SchemaError> {
        self.validate()?;
        state.match_id = self.match_id.clone();
        state.blue = self.blue.clone();
        state.orange = self.orange.clone();
        state.best_of = self.best_of;
        state.series_blue_wins = self.series_blue_wins;
        state.series_orange_wins = self.series_orange_wins;
        state.roster_locked = true;
        state.recompute_heat();
        Ok(())
    }

    /// Official team name for a side, used by overlays and scorebugs.
    pub fn official_name(&self, side: Side) -> &str {
        &self.team(side).name
    }

    /// Compact tag for a side (2-4 uppercase characters).
    pub fn official_tag(&self, side: Side) -> String {
        self.team(side).normalized_tag()
    }

    /// Validate and normalize a manifest before saving it to the database.
    pub fn validated(mut self) -> Result<Self, SchemaError> {
        self.blue.tag = self.blue.normalized_tag();
        self.orange.tag = self.orange.normalized_tag();
        self.validate()?;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{GameKind, MatchState, TeamIdentity};

    fn manifest(blue_tag: &str, orange_tag: &str) -> RosterLockManifest {
        RosterLockManifest::new(
            "league-1",
            "season-1",
            "match-9",
            TeamIdentity::new("t1", "Vanguard", blue_tag, "#38BDF8", "#0C0C0F"),
            TeamIdentity::new("t2", "Solar IX", orange_tag, "#FF8A3D", "#0C0C0F"),
            5,
            5_000,
        )
    }

    #[test]
    fn apply_overrides_identity_and_preserves_live_score() {
        let mut state = MatchState::new(
            "match-9",
            GameKind::RocketLeague,
            "srt://observer-02",
            TeamIdentity::new("lobby-b", "lobby_blue_123", "LB", "#111111", "#111111"),
            TeamIdentity::new("lobby-o", "lobby_orange_9", "LO", "#222222", "#222222"),
            5,
            300,
            0,
        );
        state.blue_score = 2;
        state.orange_score = 2;

        let m = manifest("vng", "slx");
        m.apply_to(&mut state).unwrap();

        assert!(state.roster_locked);
        assert_eq!(state.blue.name, "Vanguard");
        assert_eq!(state.blue.tag, "VNG");
        assert_eq!(state.orange.name, "Solar IX");
        assert_eq!(state.blue_score, 2);
        assert_eq!(state.orange_score, 2);
        assert_eq!(state.resolve_team_name(Side::Blue, Some("lobby_blue_123")), "Vanguard");
    }

    #[test]
    fn official_helpers_and_validation() {
        let m = manifest("vng", "slx");
        assert_eq!(m.official_name(Side::Blue), "Vanguard");
        assert_eq!(m.official_tag(Side::Orange), "SLX");
        assert_eq!(m.series_score(), (0, 0));
        let normalized = manifest("v", "slx").validated();
        // Single-character tag is rejected.
        assert!(normalized.is_err());
        // Normalization uppercases valid lowercase tags.
        let ok = manifest("vng", "slx").validated().unwrap();
        assert_eq!(ok.official_tag(Side::Blue), "VNG");
    }

    #[test]
    fn apply_rejects_invalid_manifest_without_mutating() {
        let mut state = MatchState::new(
            "match-9",
            GameKind::RocketLeague,
            "srt://observer-02",
            TeamIdentity::new("t1", "Old Blue", "OLD", "#38BDF8", "#0C0C0F"),
            TeamIdentity::new("t2", "Old Orange", "OLO", "#FF8A3D", "#0C0C0F"),
            5,
            300,
            0,
        );
        let mut bad = manifest("VNG", "SLX");
        bad.best_of = 5;
        bad.series_blue_wins = 3;
        assert!(bad.apply_to(&mut state).is_err());
        assert!(!state.roster_locked);
        assert_eq!(state.blue.name, "Old Blue");
    }
}
