//! Overlay snapshot hub: the single JSON state object pushed to every OBS
//! Browser Source and the touch director.

use cast_schema::types::now_ms;
use cast_schema::{
    AdapterHealth, BroadcastEvent, ClockPhase, ClockStateMachine, GameKind, MatchState,
    PlayerTelemetry, Side, TeamIdentity,
};
use serde::{Deserialize, Serialize};
use parking_lot::RwLock;
use tokio::sync::broadcast;

/// Animated lower-third chyron triggered from the Director UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LowerThird {
    pub title: String,
    pub subtitle: String,
    #[serde(default = "default_accent")]
    pub accent_color: String,
    #[serde(default)]
    pub visible: bool,
}

fn default_accent() -> String {
    "#FF8A3D".to_string()
}

impl LowerThird {
    pub fn new(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        accent_color: impl Into<String>,
        visible: bool,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            accent_color: accent_color.into(),
            visible,
        }
    }
}

/// Snapshot pushed to overlays. Field names are snake_case and shared with
/// `apps/overlays/assets/overlay.js`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BroadcastSnapshot {
    pub updated_at_ms: i64,
    pub program_match_id: Option<String>,
    pub preview_match_id: Option<String>,
    pub panic_active: bool,
    pub watermark: bool,
    pub lower_third: Option<LowerThird>,
    pub last_event: Option<BroadcastEvent>,
    pub matches: Vec<MatchState>,
}

impl BroadcastSnapshot {
    /// Empty broadcast snapshot.
    pub fn empty(now: i64) -> Self {
        Self {
            updated_at_ms: now,
            program_match_id: None,
            preview_match_id: None,
            panic_active: false,
            watermark: true,
            lower_third: None,
            last_event: None,
            matches: Vec::new(),
        }
    }

    pub fn match_by_id(&self, match_id: &str) -> Option<&MatchState> {
        self.matches.iter().find(|m| m.match_id == match_id)
    }

    pub fn program(&self) -> Option<&MatchState> {
        self.program_match_id
            .as_deref()
            .and_then(|id| self.match_by_id(id))
    }

    /// Matches sorted by RedZone Heat Score, hottest first (advisory only).
    pub fn matches_by_heat(&self) -> Vec<&MatchState> {
        let mut sorted: Vec<&MatchState> = self.matches.iter().collect();
        sorted.sort_by(|a, b| b.heat.score.cmp(&a.heat.score));
        sorted
    }
}

/// Shared overlay state with a broadcast fan-out channel of pre-serialized
/// JSON frames.
pub struct OverlayHub {
    snapshot: RwLock<BroadcastSnapshot>,
    frames: broadcast::Sender<String>,
}

impl OverlayHub {
    pub fn new(initial: BroadcastSnapshot) -> Self {
        let (frames, _) = broadcast::channel(256);
        Self {
            snapshot: RwLock::new(initial),
            frames,
        }
    }

    /// Four live demo matches matching the blueprint control board simulator.
    pub fn default_demo() -> Self {
        Self::new(demo_snapshot(now_ms()))
    }

    pub async fn snapshot(&self) -> BroadcastSnapshot {
        self.snapshot_now()
    }

    /// Synchronous snapshot read (used by the synchronous Director command core).
    pub fn snapshot_now(&self) -> BroadcastSnapshot {
        self.snapshot.read().clone()
    }

    /// Current snapshot serialized as a single JSON frame.
    pub async fn frame_json(&self) -> String {
        let snapshot = self.snapshot.read();
        serde_json::to_string(&*snapshot).unwrap_or_else(|_| "{}".to_string())
    }

    /// Subscribe to serialized snapshot frames.
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.frames.subscribe()
    }

    pub fn subscriber_count(&self) -> usize {
        self.frames.receiver_count()
    }

    /// Replace the snapshot, stamp `updated_at_ms`, and broadcast it.
    pub async fn set_snapshot(&self, snapshot: BroadcastSnapshot) -> BroadcastSnapshot {
        self.set_snapshot_now(snapshot)
    }

    /// Synchronous replace (stamp + broadcast), for synchronous command cores.
    pub fn set_snapshot_now(&self, mut snapshot: BroadcastSnapshot) -> BroadcastSnapshot {
        snapshot.updated_at_ms = now_ms();
        let frame = serde_json::to_string(&snapshot).unwrap_or_else(|_| "{}".to_string());
        *self.snapshot.write() = snapshot.clone();
        let _ = self.frames.send(frame);
        snapshot
    }

    /// Mutate the snapshot in place, then stamp and broadcast it.
    pub async fn update<F>(&self, mutate: F) -> BroadcastSnapshot
    where
        F: FnOnce(&mut BroadcastSnapshot),
    {
        let mut guard = self.snapshot.write();
        mutate(&mut guard);
        guard.updated_at_ms = now_ms();
        let snapshot = guard.clone();
        drop(guard);
        if let Ok(frame) = serde_json::to_string(&snapshot) {
            let _ = self.frames.send(frame);
        }
        snapshot
    }
}

impl Default for OverlayHub {
    fn default() -> Self {
        Self::default_demo()
    }
}

/// Build the four-match demo snapshot (same data as the blueprint simulator).
pub fn demo_snapshot(now: i64) -> BroadcastSnapshot {
    let matches = vec![
        demo_match(
            "m1",
            GameKind::RocketLeague,
            "srt://observer-01",
            ("OBSIDIAN", "OBS", "#38BDF8", "#0C0F1A"),
            ("APEX NOVA", "APX", "#FF8A3D", "#1A0F0A"),
            3,
            1,
            5,
            2,
            0,
            138,
            300,
            &[
                ("Vex", Side::Blue, 78),
                ("Kite", Side::Blue, 42),
                ("Orbit", Side::Blue, 96),
                ("Nyx", Side::Orange, 61),
                ("Rook", Side::Orange, 33),
                ("Flare", Side::Orange, 88),
            ],
            now,
        ),
        demo_match(
            "m2",
            GameKind::RocketLeague,
            "srt://observer-02",
            ("VANGUARD", "VNG", "#38BDF8", "#0C0F1A"),
            ("SOLAR IX", "SLX", "#FF8A3D", "#1A0F0A"),
            2,
            2,
            5,
            1,
            1,
            24,
            300,
            &[
                ("Atlas", Side::Blue, 64),
                ("Echo", Side::Blue, 91),
                ("Juno", Side::Blue, 55),
                ("Sable", Side::Orange, 72),
                ("Volt", Side::Orange, 47),
                ("Wren", Side::Orange, 99),
            ],
            now,
        ),
        demo_match(
            "m3",
            GameKind::Cs2,
            "srt://observer-03",
            ("KINETIC", "KIN", "#38BDF8", "#0C0F1A"),
            ("FROSTBITE", "FRB", "#FF8A3D", "#1A0F0A"),
            11,
            11,
            3,
            1,
            1,
            42,
            115,
            &[],
            now,
        ),
        demo_match(
            "m4",
            GameKind::Manual,
            "srt://observer-04",
            ("D20 SQUAD", "D20", "#38BDF8", "#0C0F1A"),
            ("CHIMERA", "CHM", "#FF8A3D", "#1A0F0A"),
            1,
            0,
            5,
            0,
            0,
            230,
            300,
            &[
                ("Nova", Side::Blue, 36),
                ("Grit", Side::Blue, 71),
                ("Zed", Side::Orange, 58),
            ],
            now,
        ),
    ];

    BroadcastSnapshot {
        updated_at_ms: now,
        program_match_id: Some("m1".to_string()),
        preview_match_id: Some("m2".to_string()),
        panic_active: false,
        watermark: true,
        lower_third: None,
        last_event: None,
        matches,
    }
}

#[allow(clippy::too_many_arguments)]
fn demo_match(
    id: &str,
    game: GameKind,
    source: &str,
    blue: (&str, &str, &str, &str),
    orange: (&str, &str, &str, &str),
    blue_score: u16,
    orange_score: u16,
    best_of: u8,
    series_blue_wins: u8,
    series_orange_wins: u8,
    remaining_seconds: i64,
    regulation_seconds: u32,
    players: &[(&str, Side, u8)],
    now: i64,
) -> MatchState {
    let mut state = MatchState::new(
        id,
        game,
        source,
        TeamIdentity::new(format!("{id}-blue"), blue.0, blue.1, blue.2, blue.3),
        TeamIdentity::new(format!("{id}-orange"), orange.0, orange.1, orange.2, orange.3),
        best_of,
        regulation_seconds,
        now,
    );
    state.blue_score = blue_score;
    state.orange_score = orange_score;
    state.series_blue_wins = series_blue_wins;
    state.series_orange_wins = series_orange_wins;

    let mut clock = ClockStateMachine::new(regulation_seconds, now).into_state();
    clock.phase = ClockPhase::Regulation;
    clock.remaining_ms = remaining_seconds.saturating_mul(1000);
    clock.last_tick_ms = now;
    state.clock = clock;

    state.roster_locked = true;
    state.adapter_health = AdapterHealth::Healthy;
    state.players = players
        .iter()
        .map(|(name, side, boost)| {
            let mut player = PlayerTelemetry::new(*name, *side);
            player.boost = Some(*boost);
            player.is_supersonic = *boost >= 90;
            player.normalized()
        })
        .collect();
    state.recompute_heat();
    state
}
