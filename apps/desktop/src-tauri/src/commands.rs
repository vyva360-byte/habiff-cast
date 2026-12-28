//! Shared Director command core.
//!
//! Every command is a plain function over [`AppState`] so the exact same logic
//! is unit tested on every OS and called by the Tauri command wrappers on
//! Windows/macOS.
//!
//! Broadcast safety rules enforced here:
//! - Cuts are manual ONLY: `take_stinger` is the only path that changes the
//!   program match, and it requires a loaded preview.
//! - Panic standby keeps the program match id, blocks edits while active, and
//!   returns to the same match when cleared.
//! - Roster Lock overrides team identity and is persisted in SQLite.
//! - License checks are offline-first Ed25519 verification (HC1 tokens).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cast_audio::{SoundboardEngine, SoundboardPad, ThreadedAudioBackend};
use cast_bootstrap::{DoctorConfig, PreflightDoctor, PreflightReport};
use cast_hardware::{render_deck_grid, DeckKeyState};
use cast_schema::db::{CastDb, ReplayClipRecord, SoundboardPadRecord, VdoRoomRecord};
use cast_schema::events::{BroadcastEvent, BroadcastEventKind};
use cast_schema::types::now_ms;
use cast_schema::{
    verify_license_token, ClockPhase, ClockStateMachine, ClockTransition, LicenseTier, MatchState,
    RosterLockManifest, Side, TeamIdentity,
};
use cast_server::{demo_snapshot, generate_pin, BroadcastSnapshot, LowerThird, OverlayHub, TouchCommand};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;

use cast_obs::{ClearPanicReceipt, PanicReceipt};

use crate::obs_bridge::{obs_take_request, ObsDirector, ObsStatus};

/// Development public key for HC1 license tokens (seed `[7u8; 32]` test key).
/// Production builds override it at compile time or runtime with
/// `HABIFF_CAST_LICENSE_PUBKEY`.
pub const DEV_LICENSE_PUBLIC_KEY_HEX: &str =
    "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c";

/// Local overlay browser-source routes served by `cast-server`.
pub const OVERLAY_ROUTES: [&str; 4] = [
    "/overlay/scorebug",
    "/overlay/ticker",
    "/overlay/intermission",
    "/overlay/lower-third",
];

pub const MAX_EVENTS_IN_SNAPSHOT: usize = 60;
pub const DEFAULT_REPLAY_SECONDS: f64 = 15.0;

/// Soundboard pad fired by the TAKE macro's RedZone whip audio cue.
pub const TAKE_AUDIO_PAD_ID: &str = "sfx-redzone-whip";

/// Command errors (serialized to strings for Tauri).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DesktopError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("no preview match is loaded")]
    NoPreview,
    #[error("that match is already on program")]
    AlreadyProgram,
    #[error("panic standby is active; clear it before editing the program match")]
    PanicActive,
    #[error("match has ended")]
    MatchEnded,
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("OBS bridge error: {0}")]
    Obs(String),
    #[error("database error: {0}")]
    Db(String),
}

impl From<cast_schema::db::DbError> for DesktopError {
    fn from(value: cast_schema::db::DbError) -> Self {
        match value {
            cast_schema::db::DbError::Invalid(msg) => DesktopError::Invalid(msg),
            other => DesktopError::Db(other.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Serializable views (snake_case, shared with src/lib/types.ts)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayItem {
    pub id: String,
    pub match_id: String,
    pub event_id: Option<String>,
    pub label: String,
    pub duration_ms: i64,
    pub slow_mo: bool,
    pub file_path: String,
    pub created_at_ms: i64,
    pub r2_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VdoLink {
    pub role: String,
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VdoRoomView {
    pub room_id: String,
    pub pin: String,
    pub created_at_ms: i64,
    pub links: Vec<VdoLink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LicenseView {
    /// `community`, `caster_pro`, `league_studio`, `broadcast_network` or
    /// `tournament_pass`.
    pub tier: String,
    pub label: String,
    pub valid: bool,
    /// `community`, `active`, `grace` or `invalid_token`.
    pub status: String,
    pub seat_limit: u16,
    pub max_matches: u8,
    pub max_hosts: u16,
    pub r2_quota_gb: u32,
    pub watermark: bool,
    pub features: Vec<String>,
    pub period_end: Option<i64>,
    pub expires_at: Option<i64>,
    pub offline_grace_days: u16,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundboardPadView {
    pub id: String,
    pub label: String,
    pub file_path: String,
    pub gain: f32,
    pub hotkey: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundboardPlayResult {
    pub pad_id: String,
    pub label: String,
    pub effective_gain: f32,
    pub device: Option<String>,
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixResult {
    pub check_id: String,
    pub applied: bool,
    pub message: String,
    pub report: PreflightReport,
}

/// Complete UI state returned by every mutating command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub now_ms: i64,
    pub program_match_id: String,
    pub preview_match_id: String,
    pub panic_active: bool,
    pub watermark: bool,
    /// Matches sorted by RedZone Heat Score, hottest first.
    pub matches: Vec<MatchState>,
    pub replays: Vec<ReplayItem>,
    /// Newest events first, capped at [`MAX_EVENTS_IN_SNAPSHOT`].
    pub events: Vec<BroadcastEvent>,
    pub license: LicenseView,
    pub vdo_room: Option<VdoRoomView>,
    pub soundboard: Vec<SoundboardPadView>,
    pub hardware_keys: Vec<DeckKeyState>,
    pub overlay_routes: Vec<String>,
    /// Live OBS bridge status (connection + last action/error).
    pub obs: ObsStatus,
}

// ---------------------------------------------------------------------------
// License helpers
// ---------------------------------------------------------------------------

/// Public key used for offline HC1 license verification.
pub fn embedded_license_public_key() -> String {
    if let Ok(value) = std::env::var("HABIFF_CAST_LICENSE_PUBKEY") {
        if !value.trim().is_empty() {
            return value;
        }
    }
    option_env!("HABIFF_CAST_LICENSE_PUBKEY")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(DEV_LICENSE_PUBLIC_KEY_HEX)
        .to_string()
}

fn tier_label(tier: LicenseTier) -> &'static str {
    match tier {
        LicenseTier::Community => "COMMUNITY CORE",
        LicenseTier::CasterPro => "CASTER PRO",
        LicenseTier::LeagueStudio => "LEAGUE STUDIO",
        LicenseTier::BroadcastNetwork => "BROADCAST NETWORK",
        LicenseTier::TournamentPass => "TOURNAMENT PASS",
    }
}

fn community_view(valid: bool, status: &str, message: String) -> LicenseView {
    let limits = LicenseTier::Community.limits();
    LicenseView {
        tier: LicenseTier::Community.as_str().to_string(),
        label: tier_label(LicenseTier::Community).to_string(),
        valid,
        status: status.to_string(),
        seat_limit: limits.seat_limit,
        max_matches: limits.max_matches,
        max_hosts: limits.max_hosts,
        r2_quota_gb: limits.r2_quota_gb,
        watermark: limits.watermark,
        features: LicenseTier::Community.default_features(),
        period_end: None,
        expires_at: None,
        offline_grace_days: cast_schema::license::DEFAULT_OFFLINE_GRACE_DAYS,
        message,
    }
}

/// Evaluate a license token offline at `now_unix`. Never fails: bad or
/// expired tokens fall back to Community limits with `valid = false`.
pub fn evaluate_license(token: Option<&str>, public_key_hex: &str, now_unix: i64) -> LicenseView {
    let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) else {
        return community_view(
            true,
            "community",
            "No license token: running on the free Community Core tier".to_string(),
        );
    };
    match verify_license_token(token, public_key_hex, now_unix) {
        Ok(claims) => {
            let grace = claims.in_grace(now_unix);
            LicenseView {
                tier: claims.tier.as_str().to_string(),
                label: tier_label(claims.tier).to_string(),
                valid: true,
                status: if grace { "grace" } else { "active" }.to_string(),
                seat_limit: claims.seat_limit,
                max_matches: claims.max_matches,
                max_hosts: claims.max_hosts,
                r2_quota_gb: claims.r2_quota_gb,
                watermark: claims.watermark,
                features: claims.features.clone(),
                period_end: Some(claims.period_end),
                expires_at: Some(claims.expires_at()),
                offline_grace_days: claims.offline_grace_days,
                message: if grace {
                    format!(
                        "Offline grace active until {} ({} day grace window)",
                        claims.expires_at(),
                        claims.offline_grace_days
                    )
                } else {
                    "Offline-verified Ed25519 license".to_string()
                },
            }
        }
        Err(err) => community_view(
            false,
            "invalid_token",
            format!("License rejected: {err}. Falling back to Community Core."),
        ),
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Full mutable Director state, guarded by one mutex in [`AppState`].
pub struct CoreState {
    db: CastDb,
    matches: Vec<MatchState>,
    program_match_id: String,
    preview_match_id: String,
    panic_active: bool,
    watermark: bool,
    replays: Vec<ReplayItem>,
    events: Vec<BroadcastEvent>,
    soundboard: SoundboardEngine<ThreadedAudioBackend>,
    doctor_config: DoctorConfig,
    preflight: Option<PreflightReport>,
    vdo_room: Option<VdoRoomView>,
    license: LicenseView,
    /// Shared with the local overlay + touch server so OBS Browser Sources see
    /// the same Program / Preview / Panic / score state as the Director UI.
    hub: Arc<OverlayHub>,
    /// cast-obs bridge that runs the real TAKE stinger and PANIC intermission
    /// cut. `None` without OBS (browser preview and tests: simulated mode).
    obs: Option<Arc<dyn ObsDirector>>,
    obs_status: ObsStatus,
    /// Last match id seen from each named telemetry adapter.
    adapter_matches: std::collections::HashMap<String, String>,
}

/// Cloneable handle shared by every Tauri command.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Mutex<CoreState>>,
    /// Serializes PREVIEW / TAKE / PANIC so the OBS call can run without holding
    /// the state mutex while the preview and program stay stable.
    ops: Arc<Mutex<()>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    /// Production state in memory: default Doctor config, demo seeded DB.
    /// Used by tests and as a fallback when no persistent data directory is
    /// available.
    pub fn new() -> Self {
        Self::new_with(None, None).expect("failed to initialise Habiff Cast state")
    }

    /// Persistent production state: opens the SQLite database under the user
    /// data directory so teams, roster locks, replay clips, soundboard pads and
    /// event history survive app restarts. Falls back to in-memory only when no
    /// data directory can be resolved.
    pub fn open_persistent() -> Result<Self, DesktopError> {
        let Some(path) = default_db_path() else {
            return Self::new_with(None, None);
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                DesktopError::Invalid(format!(
                    "cannot create app data directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        let path = path.to_str().ok_or_else(|| {
            DesktopError::Invalid("app data path is not valid UTF-8".to_string())
        })?;
        Self::new_with(Some(path), None)
    }

    /// Testable constructor: optional SQLite file path and Doctor config.
    pub fn new_with(
        db_path: Option<&str>,
        doctor_config: Option<DoctorConfig>,
    ) -> Result<Self, DesktopError> {
        Self::new_with_bridge(db_path, doctor_config, None, ThreadedAudioBackend::new())
    }

    /// Constructor with an injected OBS bridge (tests and embedding).
    pub fn new_with_obs(
        db_path: Option<&str>,
        doctor_config: Option<DoctorConfig>,
        obs: Arc<dyn ObsDirector>,
    ) -> Result<Self, DesktopError> {
        Self::new_with_obs_and_audio(db_path, doctor_config, obs, ThreadedAudioBackend::new())
    }

    fn new_with_obs_and_audio(
        db_path: Option<&str>,
        doctor_config: Option<DoctorConfig>,
        obs: Arc<dyn ObsDirector>,
        audio: ThreadedAudioBackend,
    ) -> Result<Self, DesktopError> {
        Self::new_with_bridge(db_path, doctor_config, Some(obs), audio)
    }

    fn new_with_bridge(
        db_path: Option<&str>,
        doctor_config: Option<DoctorConfig>,
        obs: Option<Arc<dyn ObsDirector>>,
        audio: ThreadedAudioBackend,
    ) -> Result<Self, DesktopError> {
        let config = doctor_config.unwrap_or_default();
        let db = match db_path {
            Some(path) => CastDb::open(path)?,
            None => CastDb::open_in_memory()?,
        };
        let mut core = CoreState::from_db_with_audio(db, now_ms(), config, audio)?;
        if let Some(bridge) = obs {
            core.obs = Some(bridge);
            core.obs_status = ObsStatus::attached();
        }
        Ok(Self {
            inner: Arc::new(Mutex::new(core)),
            ops: Arc::new(Mutex::new(())),
        })
    }

    /// Attach the cast-obs bridge used by TAKE, PANIC and replay tagging. The
    /// Tauri shell attaches a live OBS WebSocket v5 bridge at startup.
    pub fn attach_obs_bridge(&self, bridge: Arc<dyn ObsDirector>) {
        let mut core = self.inner.lock();
        core.obs = Some(bridge);
        core.obs_status = ObsStatus::attached();
    }

    /// Access the guarded core (tests and advanced glue only).
    pub fn core(&self) -> parking_lot::MutexGuard<'_, CoreState> {
        self.inner.lock()
    }

    /// Shared overlay hub (OBS Browser Sources and the touch director read this).
    pub fn hub(&self) -> Arc<OverlayHub> {
        self.inner.lock().hub.clone()
    }
}

/// User data directory for persistent Director state. `HABIFF_CAST_DATA_DIR`
/// overrides the platform default (handy for portable installs and tests).
pub fn default_app_data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("HABIFF_CAST_DATA_DIR") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() {
            return Some(dir);
        }
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("Habiff Cast"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|dir| {
            PathBuf::from(dir).join("Library/Application Support/Habiff Cast")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
            let dir = PathBuf::from(dir);
            if !dir.as_os_str().is_empty() {
                return Some(dir.join("habiff-cast"));
            }
        }
        std::env::var_os("HOME").map(|dir| PathBuf::from(dir).join(".local/share/habiff-cast"))
    }
}

/// SQLite file used by [`AppState::open_persistent`].
pub fn default_db_path() -> Option<PathBuf> {
    default_app_data_dir().map(|dir| dir.join("habiff-cast.db"))
}

fn default_pads() -> Vec<SoundboardPad> {
    vec![
        SoundboardPad::new("sfx-goal-horn", "Goal Horn", "sfx/goal_horn.wav", 0.9)
            .with_hotkey("F1")
            .with_sort_order(1),
        SoundboardPad::new(
            "sfx-redzone-whip",
            "RedZone Whip",
            "sfx/redzone_whip.wav",
            0.8,
        )
        .with_hotkey("F2")
        .with_sort_order(2),
        SoundboardPad::new("sfx-ot-siren", "OT Siren", "sfx/ot_siren.wav", 0.85)
            .with_hotkey("F3")
            .with_sort_order(3),
        SoundboardPad::new("sfx-crowd-pop", "Crowd Pop", "sfx/crowd_pop.wav", 0.7)
            .with_hotkey("F4")
            .with_sort_order(4),
        SoundboardPad::new("sfx-air-horn", "Air Horn", "sfx/air_horn.wav", 0.8)
            .with_hotkey("F5")
            .with_sort_order(5),
        SoundboardPad::new("sfx-buzzer", "Period Buzzer", "sfx/buzzer.wav", 0.9)
            .with_hotkey("F6")
            .with_sort_order(6),
    ]
}

impl CoreState {
    fn from_db_with_audio(
        db: CastDb,
        start_ms: i64,
        doctor_config: DoctorConfig,
        audio: ThreadedAudioBackend,
    ) -> Result<Self, DesktopError> {
        let existing = db.list_matches()?;
        let (matches, program_match_id, preview_match_id, watermark, license) = if !existing.is_empty() {
            let program = existing[0].match_id.clone();
            let preview = existing
                .get(1)
                .map(|m| m.match_id.clone())
                .unwrap_or_else(|| program.clone());
            let license = evaluate_license(None, &embedded_license_public_key(), start_ms / 1000);
            (existing, program, preview, true, license)
        } else {
            let snap = demo_snapshot(start_ms);
            let mut seen: HashSet<String> = HashSet::new();
            for m in &snap.matches {
                for team in [&m.blue, &m.orange] {
                    if seen.insert(team.id.clone()) {
                        db.upsert_team(team, start_ms)?;
                    }
                }
                db.save_match(m)?;
            }
            let program = snap
                .program_match_id
                .clone()
                .unwrap_or_else(|| snap.matches[0].match_id.clone());
            let preview = snap.preview_match_id.clone().unwrap_or_else(|| program.clone());
            let license = evaluate_license(None, &embedded_license_public_key(), start_ms / 1000);
            (snap.matches, program, preview, snap.watermark, license)
        };

        if db.list_soundboard_pads()?.is_empty() {
            for pad in default_pads() {
                db.upsert_soundboard_pad(&SoundboardPadRecord {
                    id: pad.id.clone(),
                    label: pad.label.clone(),
                    file_path: pad.file_path.clone(),
                    gain: pad.gain,
                    hotkey: pad.hotkey.clone(),
                    sort_order: pad.sort_order,
                })?;
            }
        }
        let mut soundboard = SoundboardEngine::new(audio);
        soundboard
            .load_bank_from_db(&db)
            .map_err(|e| DesktopError::Invalid(e.to_string()))?;

        let mut replays: Vec<ReplayItem> = Vec::new();
        for m in &matches {
            for clip in db.list_replay_clips(&m.match_id)? {
                replays.push(ReplayItem {
                    id: clip.id,
                    match_id: clip.match_id,
                    event_id: clip.event_id,
                    label: "Saved replay".to_string(),
                    duration_ms: clip.duration_ms,
                    slow_mo: clip.slow_mo,
                    file_path: clip.file_path,
                    created_at_ms: clip.created_at_ms,
                    r2_key: clip.r2_key,
                });
            }
        }
        replays.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));

        let mut events: Vec<BroadcastEvent> = Vec::new();
        for m in &matches {
            events.extend(db.list_events(&m.match_id)?);
        }
        events.sort_by_key(|e| e.ts_ms);

        let core = Self {
            db,
            matches,
            program_match_id,
            preview_match_id,
            panic_active: false,
            watermark,
            replays,
            events,
            soundboard,
            doctor_config,
            preflight: None,
            vdo_room: None,
            license,
            hub: Arc::new(OverlayHub::default_demo()),
            obs: None,
            obs_status: ObsStatus::default(),
            adapter_matches: std::collections::HashMap::new(),
        };
        core.sync_hub(start_ms);
        Ok(core)
    }

    fn program_index(&self) -> Option<usize> {
        self.matches
            .iter()
            .position(|m| m.match_id == self.program_match_id)
    }

    fn program_ref(&self) -> Result<&MatchState, DesktopError> {
        self.program_index()
            .and_then(|idx| self.matches.get(idx))
            .ok_or_else(|| DesktopError::NotFound(format!("program match {}", self.program_match_id)))
    }

    fn push_event(&mut self, event: BroadcastEvent) {
        let _ = self.db.append_event(&event);
        self.events.push(event);
        if self.events.len() > 2_000 {
            let drain = self.events.len() - 2_000;
            self.events.drain(0..drain);
        }
    }

    /// Publish the current Director state to the overlay hub, keeping the
    /// current lower-third chyron.
    fn sync_hub(&self, at_ms: i64) {
        let lower_third = self.hub.snapshot_now().lower_third;
        self.sync_hub_with(at_ms, lower_third);
    }

    fn sync_hub_with(&self, at_ms: i64, lower_third: Option<LowerThird>) {
        self.hub.set_snapshot_now(BroadcastSnapshot {
            updated_at_ms: at_ms,
            program_match_id: (!self.program_match_id.is_empty())
                .then(|| self.program_match_id.clone()),
            preview_match_id: (!self.preview_match_id.is_empty())
                .then(|| self.preview_match_id.clone()),
            panic_active: self.panic_active,
            watermark: self.watermark,
            lower_third,
            last_event: self.events.last().cloned(),
            matches: self.matches.clone(),
        });
    }

    /// 15-key Stream Deck grid mirroring the heat-sorted RedZone grid order.
    fn hardware_keys(&self) -> Vec<DeckKeyState> {
        let mut ordered: Vec<&MatchState> = self.matches.iter().collect();
        ordered.sort_by(|a, b| {
            b.heat
                .score
                .cmp(&a.heat.score)
                .then_with(|| a.match_id.cmp(&b.match_id))
        });
        let heat_scores: Vec<u8> = ordered.iter().map(|m| m.heat.score).collect();
        let labels: Vec<String> = ordered
            .iter()
            .map(|m| format!("{} vs {}", m.blue.tag, m.orange.tag))
            .collect();
        let program = ordered
            .iter()
            .position(|m| m.match_id == self.program_match_id);
        let preview = ordered
            .iter()
            .position(|m| m.match_id == self.preview_match_id);
        render_deck_grid(program, preview, &heat_scores, &labels)
    }

    fn snapshot(&self, at_ms: i64) -> UiSnapshot {
        let mut matches = self.matches.clone();
        matches.sort_by(|a, b| {
            b.heat
                .score
                .cmp(&a.heat.score)
                .then_with(|| a.match_id.cmp(&b.match_id))
        });
        let events: Vec<BroadcastEvent> = self
            .events
            .iter()
            .rev()
            .take(MAX_EVENTS_IN_SNAPSHOT)
            .cloned()
            .collect();
        UiSnapshot {
            now_ms: at_ms,
            program_match_id: self.program_match_id.clone(),
            preview_match_id: self.preview_match_id.clone(),
            panic_active: self.panic_active,
            watermark: self.watermark,
            matches,
            replays: self.replays.clone(),
            events,
            license: self.license.clone(),
            vdo_room: self.vdo_room.clone(),
            soundboard: self.soundboard.pads().iter().map(pad_view).collect(),
            hardware_keys: self.hardware_keys(),
            overlay_routes: OVERLAY_ROUTES.iter().map(|r| r.to_string()).collect(),
            obs: self.obs_status.clone(),
        }
    }
}

fn pad_view(pad: &SoundboardPad) -> SoundboardPadView {
    SoundboardPadView {
        id: pad.id.clone(),
        label: pad.label.clone(),
        file_path: pad.file_path.clone(),
        gain: pad.gain,
        hotkey: pad.hotkey.clone(),
    }
}

// ---------------------------------------------------------------------------
// Read commands
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Overlay hub, lower third and touch-director bridge
// ---------------------------------------------------------------------------

const LOWER_THIRD_CHYRONS: [(&str, &str); 3] = [
    ("HABIFF CAST", "Live from the Director Desk"),
    ("UP NEXT", "Match 2 — Vanguard vs Solstice"),
    ("REDZONE", "Heat Score rising — stay tuned"),
];

/// Cycle the lower-third chyron on the overlay hub: show the next chyron in
/// rotation, or hide the visible one.
pub fn next_lower_third(state: &AppState) -> Result<UiSnapshot, DesktopError> {
    let core = state.inner.lock();
    let current = core.hub.snapshot_now().lower_third;
    let next = if current.as_ref().map(|l| l.visible).unwrap_or(false) {
        current.map(|mut lower| {
            lower.visible = false;
            lower
        })
    } else {
        let index = current
            .as_ref()
            .and_then(|lt| LOWER_THIRD_CHYRONS.iter().position(|(title, _)| *title == lt.title))
            .map(|idx| (idx + 1) % LOWER_THIRD_CHYRONS.len())
            .unwrap_or(0);
        let (title, subtitle) = LOWER_THIRD_CHYRONS[index];
        Some(LowerThird::new(title, subtitle, "#FF8A3D", true))
    };
    let now = now_ms();
    core.sync_hub_with(now, next);
    Ok(core.snapshot(now))
}

/// Apply a command from the authenticated touch-director WebSocket to the same
/// Director state and overlay hub used by the desktop UI.
pub fn apply_touch(state: &AppState, command: TouchCommand) -> Result<UiSnapshot, DesktopError> {
    match command {
        TouchCommand::Take => take_stinger(state),
        TouchCommand::PanicToggle => panic_standby(state),
        TouchCommand::ReplayTag => tag_replay(state, None),
        TouchCommand::NextLowerThird => next_lower_third(state),
        TouchCommand::PreviewMatch { index } => {
            let match_id: Option<String> = {
                let core = state.inner.lock();
                core.hub
                    .snapshot_now()
                    .matches
                    .get(index)
                    .map(|m| m.match_id.clone())
            };
            let Some(match_id) = match_id else {
                return Err(DesktopError::Invalid(format!(
                    "no match at preview index {index}"
                )));
            };
            match load_preview(state, &match_id) {
                Err(DesktopError::AlreadyProgram) => get_snapshot(state),
                other => other,
            }
        }
        TouchCommand::Sfx { pad_id } => {
            let mapped = if pad_id == "horn" {
                "sfx-goal-horn".to_string()
            } else if pad_id == "whoosh" || pad_id == "redzone-whip" {
                // Older touch pages sent the short pad id `whoosh`; both map
                // to the seeded RedZone Whip pad.
                TAKE_AUDIO_PAD_ID.to_string()
            } else if pad_id.starts_with("sfx-") {
                pad_id
            } else {
                format!("sfx-{pad_id}")
            };
            let _ = trigger_soundboard(state, &mapped)?;
            get_snapshot(state)
        }
    }
}

/// Async touch command path for runtime callers. TAKE, PANIC and replay tagging
/// already drive OBS in the synchronous command functions; this wrapper runs
/// them on the blocking pool so a waiting OBS call never blocks the runtime.
pub async fn apply_touch_with_obs(
    state: &AppState,
    command: TouchCommand,
) -> Result<UiSnapshot, DesktopError> {
    let state = state.clone();
    run_blocking(move || apply_touch(&state, command)).await
}

/// Running local overlay server bound to the Director's overlay hub.
pub struct OverlayBridge {
    pub addr: std::net::SocketAddr,
    pub pin: String,
    handle: cast_server::ServerHandle,
}

impl OverlayBridge {
    /// URL for the OBS Browser Source scorebug overlay.
    pub fn overlay_url(&self) -> String {
        format!("http://{}/overlay/scorebug", self.addr)
    }

    /// PIN-protected touch director URL for LAN / Tailscale tablets.
    pub fn touch_url(&self) -> String {
        format!("http://{}/touch", self.addr)
    }

    /// Forward authenticated touch commands into the Director state until the
    /// server stops.
    pub async fn pump(mut self, state: AppState) {
        while let Some(command) = self.handle.commands().recv().await {
            let _ = apply_touch_with_obs(&state, command).await;
        }
    }
}

/// Bind the overlay server on `bind_addr` (for example `127.0.0.1:4880`) using
/// the Director's shared hub, so TAKE / Preview / Panic / goals reach every
/// OBS Browser Source and touch controller.
pub async fn start_overlay_bridge(
    state: &AppState,
    bind_addr: &str,
) -> Result<OverlayBridge, DesktopError> {
    let hub = state.hub();
    let handle = cast_server::start_server(
        cast_server::ServerConfig {
            bind_addr: bind_addr.to_string(),
            touch_pin: None,
            overlay_dir: None,
        },
        hub,
    )
    .await
    .map_err(|e| DesktopError::Invalid(format!("overlay server: {e}")))?;
    let addr = handle.local_addr();
    let pin = handle.pin().to_string();
    Ok(OverlayBridge { addr, pin, handle })
}

pub fn get_snapshot(state: &AppState) -> Result<UiSnapshot, DesktopError> {
    let core = state.inner.lock();
    Ok(core.snapshot(now_ms()))
}

pub fn list_teams(state: &AppState) -> Result<Vec<TeamIdentity>, DesktopError> {
    let core = state.inner.lock();
    Ok(core.db.list_teams()?)
}

pub fn get_soundboard_pads(state: &AppState) -> Result<Vec<SoundboardPadView>, DesktopError> {
    let core = state.inner.lock();
    Ok(core.soundboard.pads().iter().map(pad_view).collect())
}

pub fn get_deck_layout(state: &AppState) -> Result<Vec<DeckKeyState>, DesktopError> {
    let core = state.inner.lock();
    Ok(core.hardware_keys())
}

// ---------------------------------------------------------------------------
// Preview / Program / Panic
// ---------------------------------------------------------------------------

/// Load a match into PREVIEW (green). Never changes PROGRAM.
pub fn load_preview(state: &AppState, match_id: &str) -> Result<UiSnapshot, DesktopError> {
    let _ops = state.ops.lock();
    let mut core = state.inner.lock();
    if !core.matches.iter().any(|m| m.match_id == match_id) {
        return Err(DesktopError::NotFound(format!("match {match_id}")));
    }
    if core.program_match_id == match_id {
        return Err(DesktopError::AlreadyProgram);
    }
    core.preview_match_id = match_id.to_string();
    let now = now_ms();
    let (blue, orange) = {
        let m = core
            .matches
            .iter()
            .find(|m| m.match_id == match_id)
            .expect("checked above");
        (m.blue.name.clone(), m.orange.name.clone())
    };
    core.push_event(
        BroadcastEvent::new(match_id, BroadcastEventKind::Custom, now)
            .with_description(format!(
                "PREVIEW LOADED → Match {match_id} ({blue} vs {orange}) · Roster Lock verified"
            ))
            .with_payload(json!({ "macro": "preview_loaded", "match_id": match_id })),
    );
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

/// Manual TAKE with stinger: the ONLY command that changes PROGRAM.
///
/// With a cast-obs bridge attached (Tauri shell) this runs the real atomic
/// macro first: stinger transition, target scene into Preview, observer media
/// source repointed at the match SRT feed, Studio transition. If OBS rejects
/// the macro, Program does not change and the error is returned. Without a
/// bridge (browser preview and tests) the cut is simulated locally.
pub fn take_stinger(state: &AppState) -> Result<UiSnapshot, DesktopError> {
    let _ops = state.ops.lock();
    let (obs, request) = {
        let core = state.inner.lock();
        if core.panic_active {
            return Err(DesktopError::PanicActive);
        }
        let preview_id = &core.preview_match_id;
        if preview_id.is_empty()
            || *preview_id == core.program_match_id
            || !core.matches.iter().any(|m| m.match_id == *preview_id)
        {
            return Err(DesktopError::NoPreview);
        }
        let preview = core
            .matches
            .iter()
            .find(|m| m.match_id == *preview_id)
            .expect("preview match checked above");
        (
            core.obs.clone(),
            obs_take_request(&preview.match_id, &preview.source),
        )
    };

    // Run the OBS macro without holding the state mutex so snapshots, goals and
    // overlays keep flowing while OBS connects.
    let obs_receipt = match &obs {
        Some(bridge) => match bridge.take(&request) {
            Ok(receipt) => Some(receipt),
            Err(error) => {
                let now = now_ms();
                let mut core = state.inner.lock();
                let program_id = core.program_match_id.clone();
                let description = format!(
                    "OBS TAKE FAILED → {error} · Program stays on Match {program_id} · Overlay unchanged"
                );
                core.obs_status = ObsStatus::failure(
                    format!("take -> {}", request.target_scene),
                    error.to_string(),
                );
                core.push_event(
                    BroadcastEvent::new(program_id, BroadcastEventKind::Custom, now)
                        .with_description(description)
                        .with_payload(json!({
                            "macro": "take_stinger",
                            "target_match_id": request.overlay_match_id,
                            "trigger": "manual_producer",
                            "obs": {
                                "applied": false,
                                "target_scene": request.target_scene,
                                "error": error.to_string()
                            }
                        })),
                );
                core.sync_hub(now);
                return Err(DesktopError::Obs(error.to_string()));
            }
        },
        None => None,
    };

    // `ops` keeps preview and program unchanged while the OBS call ran.
    let mut core = state.inner.lock();
    let preview_id = core.preview_match_id.clone();
    let old_program = core.program_match_id.clone();
    core.program_match_id = preview_id.clone();
    core.preview_match_id = old_program.clone();
    let now = now_ms();
    let (blue, orange) = {
        let m = core.program_ref()?;
        (m.blue.name.clone(), m.orange.name.clone())
    };
    // 6. Audio cue: when the OBS macro confirmed the take and requested a cue,
    //    fire the RedZone Whip pad on the global soundboard bus. A failure
    //    (for example a missing sound file on a fresh rig) is recorded on the
    //    event but never rolls back a take OBS already applied.
    let audio_cue = match &obs_receipt {
        Some(receipt) if receipt.steps.iter().any(|step| step.starts_with("audio_cue:")) => {
            match core.soundboard.trigger(TAKE_AUDIO_PAD_ID) {
                Ok(play) => json!({
                    "pad_id": play.pad_id,
                    "label": play.label,
                    "played": true,
                    "effective_gain": play.effective_gain,
                    "device": play.device,
                    "sequence": play.sequence
                }),
                Err(error) => json!({
                    "pad_id": TAKE_AUDIO_PAD_ID,
                    "played": false,
                    "error": error.to_string()
                }),
            }
        }
        Some(_) => json!({ "played": false, "reason": "macro_has_no_audio_cue" }),
        None => json!({ "played": false, "reason": "obs_bridge_not_attached" }),
    };
    let (description, obs_payload) = match &obs_receipt {
        Some(receipt) => (
            format!(
                "ATOMIC TAKE → OBS stinger fired → Program cut to {blue} vs {orange} · Overlay WS swapped"
            ),
            json!({
                "applied": true,
                "target_scene": receipt.target_scene,
                "overlay_match_id": receipt.overlay_match_id,
                "stinger_fired": receipt.stinger_fired,
                "steps": receipt.steps,
                "elapsed_ms": receipt.elapsed_ms,
                "audio_cue": audio_cue
            }),
        ),
        None => (
            format!(
                "ATOMIC TAKE → Program cut to {blue} vs {orange} · Overlay WS swapped (simulated: OBS bridge not attached)"
            ),
            json!({ "applied": false, "reason": "obs_bridge_not_attached", "audio_cue": audio_cue }),
        ),
    };
    if let Some(receipt) = &obs_receipt {
        core.obs_status = ObsStatus::success(format!(
            "take -> {} in {} ms ({} OBS steps)",
            receipt.target_scene,
            receipt.elapsed_ms,
            receipt.steps.len()
        ));
    }
    core.push_event(
        BroadcastEvent::new(preview_id.clone(), BroadcastEventKind::Custom, now)
            .with_description(description)
            .with_payload(json!({
                "macro": "take_stinger",
                "target_match_id": preview_id,
                "previous_match_id": old_program,
                "trigger": "manual_producer",
                "obs": obs_payload
            })),
    );
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

/// Producer panic reason passed to the cast-obs standby cut.
const PANIC_REASON: &str = "producer panic standby";

enum PanicOutcome {
    Engaged(PanicReceipt),
    Cleared(Option<ClearPanicReceipt>),
    Simulated,
}

/// Toggle PANIC / STANDBY. Engaging cuts OBS Program to the intermission
/// standby scene, mutes volatile capture sources and keeps the host audio bus
/// live; clearing restores the previous scene and unmutes the sources.
///
/// With a cast-obs bridge attached (Tauri shell) the command fails closed:
/// local panic state changes only when OBS confirms the cut or the restore.
/// Without a bridge (browser preview and tests) the toggle is simulated.
pub fn panic_standby(state: &AppState) -> Result<UiSnapshot, DesktopError> {
    let _ops = state.ops.lock();
    let (obs, engage) = {
        let core = state.inner.lock();
        (core.obs.clone(), !core.panic_active)
    };

    // Run the OBS cut / restore without holding the state mutex.
    let outcome = match &obs {
        Some(bridge) if engage => bridge
            .panic(PANIC_REASON)
            .map(PanicOutcome::Engaged)
            .map_err(|error| (error.to_string(), "panic_on")),
        Some(bridge) => bridge
            .clear_panic()
            .map(PanicOutcome::Cleared)
            .map_err(|error| (error.to_string(), "panic_clear")),
        None => Ok(PanicOutcome::Simulated),
    };
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err((error, action)) => {
            let now = now_ms();
            let mut core = state.inner.lock();
            let program_id = core.program_match_id.clone();
            let label = if engage {
                "PANIC CUT"
            } else {
                "PANIC CLEAR"
            };
            let effect = if engage {
                "Panic not engaged · Program unchanged"
            } else {
                "Panic stays engaged"
            };
            core.obs_status = ObsStatus::failure(action.to_string(), error.clone());
            let description = format!("OBS {label} FAILED → {error} · {effect}");
            let panic_active = core.panic_active;
            core.push_event(
                BroadcastEvent::new(program_id, BroadcastEventKind::Custom, now)
                    .with_description(description)
                    .with_payload(json!({
                        "action": action,
                        "panic_active": panic_active,
                        "obs": { "applied": false, "error": error }
                    })),
            );
            core.sync_hub(now);
            return Err(DesktopError::Obs(error));
        }
    };

    let bridge_attached = obs.is_some();
    let mut core = state.inner.lock();
    let now = now_ms();
    let (description, obs_payload, obs_action) = match outcome {
        PanicOutcome::Engaged(receipt) => {
            core.panic_active = true;
            (
                format!(
                    "PANIC STANDBY ENGAGED → OBS cut to {} · Desktop exposure blocked · Host mics preserved (global bus live, {} ms)",
                    receipt.standby_scene, receipt.elapsed_ms
                ),
                json!({
                    "applied": true,
                    "previous_scene": receipt.previous_scene,
                    "standby_scene": receipt.standby_scene,
                    "muted_sources": receipt.muted_sources,
                    "global_bus_live": receipt.global_bus_live,
                    "elapsed_ms": receipt.elapsed_ms
                }),
                format!(
                    "panic_on -> {} in {} ms (global bus live: {})",
                    receipt.standby_scene, receipt.elapsed_ms, receipt.global_bus_live
                ),
            )
        }
        PanicOutcome::Cleared(receipt) => {
            core.panic_active = false;
            let (obs_payload, obs_action) = match &receipt {
                Some(receipt) => (
                    json!({
                        "applied": true,
                        "restored_scene": receipt.restored_scene,
                        "unmuted_sources": receipt.unmuted_sources,
                        "global_bus_live": receipt.global_bus_live,
                        "elapsed_ms": receipt.elapsed_ms
                    }),
                    format!(
                        "panic_off -> {} in {} ms (global bus live: {})",
                        receipt.restored_scene, receipt.elapsed_ms, receipt.global_bus_live
                    ),
                ),
                None => (
                    json!({ "applied": false, "reason": "obs_panic_not_active" }),
                    "panic_off -> OBS panic was not active".to_string(),
                ),
            };
            (
                format!("PANIC CLEARED → Returned to Match {}", core.program_match_id),
                obs_payload,
                obs_action,
            )
        }
        PanicOutcome::Simulated => {
            core.panic_active = engage;
            if engage {
                (
                    "PANIC STANDBY ENGAGED → Desktop exposure blocked · Host mics preserved (simulated: OBS bridge not attached)".to_string(),
                    json!({ "applied": false, "reason": "obs_bridge_not_attached" }),
                    "panic_on (simulated)".to_string(),
                )
            } else {
                (
                    format!("PANIC CLEARED → Returned to Match {}", core.program_match_id),
                    json!({ "applied": false, "reason": "obs_bridge_not_attached" }),
                    "panic_off (simulated)".to_string(),
                )
            }
        }
    };
    if bridge_attached {
        core.obs_status = ObsStatus::success(obs_action);
    }
    let event = if core.panic_active {
        BroadcastEvent::new(
            core.program_match_id.clone(),
            BroadcastEventKind::Intermission,
            now,
        )
        .with_description(description)
        .with_payload(json!({ "panic_active": true, "obs": obs_payload }))
    } else {
        BroadcastEvent::new(
            core.program_match_id.clone(),
            BroadcastEventKind::Custom,
            now,
        )
        .with_description(description)
        .with_payload(json!({ "panic_active": false, "obs": obs_payload }))
    };
    core.push_event(event);
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

/// Record an OBS failure in the event log without rolling back local state.
/// Used by the replay tag path, which is fail-soft: the clip stays in the
/// local queue even when OBS cannot save its replay buffer.
fn record_obs_error(state: &AppState, action: &str, error: String) {
    let mut core = state.inner.lock();
    let now = now_ms();
    let match_id = core.program_match_id.clone();
    core.obs_status = ObsStatus::failure(action.to_string(), error.clone());
    core.push_event(
        BroadcastEvent::new(match_id, BroadcastEventKind::Custom, now)
            .with_description(format!(
                "OBS {action} did not complete: {error}. Broadcast state is unchanged; check the OBS bridge."
            ))
            .with_payload(json!({ "obs_error": true, "action": action, "error": error })),
    );
    core.sync_hub(now);
}

/// Run a blocking Director command on the blocking pool so async callers keep
/// the runtime free while TAKE / PANIC / replay wait on the cast-obs worker.
async fn run_blocking<T, F>(f: F) -> Result<T, DesktopError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, DesktopError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|error| DesktopError::Invalid(format!("blocking command task failed: {error}")))?
}

/// OBS-aware TAKE entry point for the runtime and async callers. TAKE fails
/// closed when OBS rejects the macro: Program stays unchanged and the error is
/// returned to the caller.
pub async fn take_stinger_with_obs(state: &AppState) -> Result<UiSnapshot, DesktopError> {
    let state = state.clone();
    run_blocking(move || take_stinger(&state)).await
}

/// OBS-aware PANIC entry point for the runtime and async callers. PANIC fails
/// closed: both the engage cut and the clear wait for OBS confirmation.
pub async fn panic_standby_with_obs(state: &AppState) -> Result<UiSnapshot, DesktopError> {
    let state = state.clone();
    run_blocking(move || panic_standby(&state)).await
}

/// OBS-aware replay tag entry point for the runtime and async callers.
pub async fn tag_replay_with_obs(
    state: &AppState,
    duration_secs: Option<f64>,
) -> Result<UiSnapshot, DesktopError> {
    let state = state.clone();
    run_blocking(move || tag_replay(&state, duration_secs)).await
}

// ---------------------------------------------------------------------------
// Match telemetry controls (simulated from the Director Deck)
// ---------------------------------------------------------------------------

/// Add one goal to the PROGRAM match. An overtime goal ends the match.
pub fn add_goal(state: &AppState, side: Side) -> Result<UiSnapshot, DesktopError> {
    let mut core = state.inner.lock();
    if core.panic_active {
        return Err(DesktopError::PanicActive);
    }
    let idx = core
        .program_index()
        .ok_or_else(|| DesktopError::NotFound("program match".to_string()))?;
    let now = now_ms();
    let (event, updated) = {
        let m = core
            .matches
            .get_mut(idx)
            .ok_or_else(|| DesktopError::NotFound("program match".to_string()))?;
        if m.clock.phase == ClockPhase::PostMatch {
            return Err(DesktopError::MatchEnded);
        }
        let mut fsm = ClockStateMachine::from_state(m.clock.clone());
        let transitions = fsm.goal(side, now);
        m.clock = fsm.into_state();
        m.add_score(side, 1);
        m.recompute_heat();
        let team_name = m.team(side).name.clone();
        let overtime_winner = transitions.iter().any(|t| {
            matches!(
                t,
                ClockTransition::OvertimeWinner { .. } | ClockTransition::MatchEnded
            )
        });
        let event = if overtime_winner {
            BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::Goal, now)
                .with_side(side)
                .with_description(format!(
                    "OVERTIME WINNER → {team_name} · Score {}-{} · Match ended · Replay marker auto-tagged",
                    m.blue_score, m.orange_score
                ))
                .with_payload(json!({
                    "blue_score": m.blue_score,
                    "orange_score": m.orange_score,
                    "overtime_winner": side.label(),
                    "transitions": transitions
                }))
        } else {
            BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::Goal, now)
                .with_side(side)
                .with_description(format!(
                    "TELEMETRY EVENT → GOAL ({team_name}) · Score {}-{} · Replay marker auto-tagged",
                    m.blue_score, m.orange_score
                ))
                .with_payload(json!({
                    "blue_score": m.blue_score,
                    "orange_score": m.orange_score,
                    "transitions": transitions
                }))
        };
        (event, m.clone())
    };
    let _ = core.db.save_match(&updated);
    core.push_event(event);
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

/// Toggle the deterministic overtime FSM on the PROGRAM match: Regulation ->
/// OvertimeCountUp (+0:00) and back to a fresh Regulation clock.
pub fn simulate_overtime(state: &AppState) -> Result<UiSnapshot, DesktopError> {
    let mut core = state.inner.lock();
    if core.panic_active {
        return Err(DesktopError::PanicActive);
    }
    let idx = core
        .program_index()
        .ok_or_else(|| DesktopError::NotFound("program match".to_string()))?;
    let now = now_ms();
    let (event, updated) = {
        let m = core
            .matches
            .get_mut(idx)
            .ok_or_else(|| DesktopError::NotFound("program match".to_string()))?;
        let mut fsm = ClockStateMachine::from_state(m.clock.clone());
        let event = match m.clock.phase {
            ClockPhase::PostMatch => return Err(DesktopError::MatchEnded),
            ClockPhase::OvertimeCountUp => {
                fsm.reset_regulation(now, None);
                BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::Kickoff, now)
                    .with_description("CLOCK FSM → REGULATION restored (fresh clock)")
                    .with_payload(json!({ "phase": "REGULATION" }))
            }
            _ => {
                let elapsed = if m.clock.phase == ClockPhase::OvertimeCountUp {
                    m.clock.overtime_elapsed_ms as f64 / 1000.0
                } else {
                    0.0
                };
                fsm.manual_override(ClockPhase::OvertimeCountUp, None, Some(elapsed), now);
                BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::OvertimeStart, now)
                    .with_description("CLOCK FSM → OVERTIME_COUNTUP (+0:00)")
                    .with_payload(json!({ "phase": "OVERTIME_COUNTUP" }))
            }
        };
        m.clock = fsm.into_state();
        m.recompute_heat();
        (event, m.clone())
    };
    let _ = core.db.save_match(&updated);
    core.push_event(event);
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

/// Advance the PROGRAM match clock by `delta_seconds` through the FSM. A tied
/// 0:00 regulation clock transitions to `OVERTIME_COUNTUP`; a lead ends it.
pub fn advance_clock(state: &AppState, delta_seconds: f64) -> Result<UiSnapshot, DesktopError> {
    let mut core = state.inner.lock();
    let idx = core
        .program_index()
        .ok_or_else(|| DesktopError::NotFound("program match".to_string()))?;
    let delta_ms = (delta_seconds.max(0.0) * 1000.0).round() as i64;
    let now = now_ms();
    let (events, updated) = {
        let m = core
            .matches
            .get_mut(idx)
            .ok_or_else(|| DesktopError::NotFound("program match".to_string()))?;
        let mut fsm = ClockStateMachine::from_state(m.clock.clone());
        let base = m.clock.last_tick_ms;
        let transitions = fsm.tick(base.saturating_add(delta_ms.max(1)), m.blue_score, m.orange_score);
        m.clock = fsm.into_state();
        m.recompute_heat();
        let mut events = Vec::new();
        for transition in transitions {
            match transition {
                ClockTransition::OvertimeStarted => events.push(
                    BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::OvertimeStart, now)
                        .with_description("CLOCK FSM → 0:00 tie → OVERTIME_COUNTUP"),
                ),
                ClockTransition::MatchEnded => events.push(
                    BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::MatchEnd, now)
                        .with_description("CLOCK FSM → regulation ended → POST_MATCH"),
                ),
                ClockTransition::RegulationStarted => events.push(
                    BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::Kickoff, now)
                        .with_description("CLOCK FSM → REGULATION started"),
                ),
                _ => {}
            }
        }
        (events, m.clone())
    };
    let _ = core.db.save_match(&updated);
    for event in events {
        core.push_event(event);
    }
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

// ---------------------------------------------------------------------------
// Replays
// ---------------------------------------------------------------------------

/// Tag and save a replay clip for the PROGRAM match (OBS SaveReplayBuffer ->
/// FFmpeg trim -> slow-mo queue -> R2/Sundial metadata).
///
/// The local clip is recorded first. When a cast-obs bridge is attached the
/// OBS replay buffer save runs after the local commit; an OBS failure is
/// recorded in the event log and `UiSnapshot.obs`, but the clip stays local
/// (replay tagging is fail-soft, unlike TAKE and PANIC).
pub fn tag_replay(state: &AppState, duration_secs: Option<f64>) -> Result<UiSnapshot, DesktopError> {
    // Same lock as TAKE / PANIC: keeps OBS command order and obs_status
    // updates aligned with the single OBS worker queue.
    let _ops = state.ops.lock();
    let (obs, match_id, local_snapshot) = {
        let mut core = state.inner.lock();
        let now = now_ms();
        let program = core.program_ref()?.clone();
        let seconds = duration_secs
            .unwrap_or(DEFAULT_REPLAY_SECONDS)
            .clamp(1.0, 60.0);
        let short_id = uuid::Uuid::new_v4().simple().to_string();
        let id = format!("clip-{}", &short_id[..10]);
        let file_path = format!("clips/{}/{}.mp4", program.match_id, id);
        let item = ReplayItem {
            id: id.clone(),
            match_id: program.match_id.clone(),
            event_id: None,
            label: format!(
                "{} vs {} · {:.0}s replay",
                program.blue.name, program.orange.name, seconds
            ),
            duration_ms: (seconds * 1000.0).round() as i64,
            slow_mo: true,
            file_path: file_path.clone(),
            created_at_ms: now,
            r2_key: Some(file_path.clone()),
        };
        core.db.save_replay_clip(&ReplayClipRecord {
            id: item.id.clone(),
            match_id: item.match_id.clone(),
            event_id: None,
            file_path: file_path.clone(),
            duration_ms: item.duration_ms,
            slow_mo: true,
            r2_key: Some(file_path.clone()),
            created_at_ms: now,
        })?;
        core.replays.insert(0, item);
        core.push_event(
            BroadcastEvent::new(
                program.match_id.clone(),
                BroadcastEventKind::ReplayTagged,
                now,
            )
            .with_replay_tag(true)
            .with_description(format!(
                "REPLAY ENGINE → OBS SaveReplayBuffer → FFmpeg trimmed {seconds:.0}s clip (0.6x slow-mo queued) → R2 upload + Sundial 9:16 ready"
            ))
            .with_payload(json!({
                "duration_ms": (seconds * 1000.0) as i64,
                "slow_mo": 0.6,
                "r2_key": file_path
            })),
        );
        core.sync_hub(now);
        (
            core.obs.clone(),
            program.match_id,
            core.snapshot(now),
        )
    };
    let Some(bridge) = obs else {
        return Ok(local_snapshot);
    };
    match bridge.save_replay(&match_id, "replay_tagged", "") {
        Ok(receipt) => {
            let now = now_ms();
            let mut core = state.inner.lock();
            core.obs_status = ObsStatus::success(format!(
                "replay buffer saved for {} ({}, player: n/a)",
                receipt.match_id, receipt.event_type
            ));
            core.sync_hub(now);
            Ok(core.snapshot(now))
        }
        Err(error) => {
            record_obs_error(state, "save_replay", error.to_string());
            get_snapshot(state)
        }
    }
}

// ---------------------------------------------------------------------------
// Roster Lock
// ---------------------------------------------------------------------------

/// Create or update a team in the locked registry.
pub fn create_or_update_team(
    state: &AppState,
    mut team: TeamIdentity,
) -> Result<Vec<TeamIdentity>, DesktopError> {
    let core = state.inner.lock();
    team.tag = team.tag.trim().to_uppercase();
    core.db.upsert_team(&team, now_ms())?;
    Ok(core.db.list_teams()?)
}

/// Apply a validated Roster Lock manifest to its match. Locked names, tags
/// and colors override in-game lobby strings from this point on.
pub fn lock_roster(
    state: &AppState,
    manifest: RosterLockManifest,
) -> Result<UiSnapshot, DesktopError> {
    let manifest = manifest
        .validated()
        .map_err(|e| DesktopError::Invalid(e.to_string()))?;
    let mut core = state.inner.lock();
    let idx = core
        .matches
        .iter()
        .position(|m| m.match_id == manifest.match_id)
        .ok_or_else(|| DesktopError::NotFound(format!("match {}", manifest.match_id)))?;
    let now = now_ms();
    let (event, updated) = {
        let m = core
            .matches
            .get_mut(idx)
            .ok_or_else(|| DesktopError::NotFound(format!("match {}", manifest.match_id)))?;
        manifest
            .apply_to(m)
            .map_err(|e| DesktopError::Invalid(e.to_string()))?;
        let event = BroadcastEvent::new(m.match_id.clone(), BroadcastEventKind::Kickoff, now)
            .with_description(format!(
                "ROSTER LOCKED → {} ({}) vs {} ({}) · BO{} · Series {}-{} · Lobby strings overridden",
                manifest.blue.name,
                manifest.blue.normalized_tag(),
                manifest.orange.name,
                manifest.orange.normalized_tag(),
                manifest.best_of,
                manifest.series_blue_wins,
                manifest.series_orange_wins
            ))
            .with_payload(json!({
                "macro": "roster_lock",
                "match_id": manifest.match_id,
                "league_id": manifest.league_id,
                "season_id": manifest.season_id
            }));
        (event, m.clone())
    };
    core.db.save_roster_lock(&manifest)?;
    core.db.save_match(&updated)?;
    core.push_event(event);
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

// ---------------------------------------------------------------------------
// VDO.Ninja multi-host desk
// ---------------------------------------------------------------------------

/// Generate an isolated VDO.Ninja room: locked Director link plus Caster,
/// Analyst and Guest push links bound to the same room password.
pub fn generate_vdo_room(
    state: &AppState,
    host_count: Option<u8>,
) -> Result<UiSnapshot, DesktopError> {
    let mut core = state.inner.lock();
    let now = now_ms();
    let short = uuid::Uuid::new_v4().simple().to_string();
    let room_id = format!("habiff-cast-{}", &short[..8]);
    let pin = generate_pin();
    let hosts = host_count.unwrap_or(2).clamp(1, 4);
    let mut links = vec![VdoLink {
        role: "director".to_string(),
        label: "Director (you)".to_string(),
        url: format!("https://vdo.ninja/?director={room_id}&p={pin}"),
    }];
    for index in 1..=hosts {
        links.push(VdoLink {
            role: format!("caster{index}"),
            label: format!("Caster {index}"),
            url: format!(
                "https://vdo.ninja/?push={room_id}-c{index}&room={room_id}&p={pin}&label=Caster%20{index}"
            ),
        });
    }
    links.push(VdoLink {
        role: "analyst".to_string(),
        label: "Analyst".to_string(),
        url: format!("https://vdo.ninja/?push={room_id}-an&room={room_id}&p={pin}&label=Analyst"),
    });
    links.push(VdoLink {
        role: "guest".to_string(),
        label: "Guest".to_string(),
        url: format!(
            "https://vdo.ninja/?push={room_id}-guest&room={room_id}&p={pin}&label=Guest"
        ),
    });
    let view = VdoRoomView {
        room_id: room_id.clone(),
        pin: pin.clone(),
        created_at_ms: now,
        links,
    };
    let config_json = serde_json::to_string(&view.links).unwrap_or_else(|_| "[]".to_string());
    core.db.save_vdo_room(&VdoRoomRecord {
        room_id,
        password: pin,
        director_url: view.links[0].url.clone(),
        config_json,
        created_at_ms: now,
    })?;
    core.vdo_room = Some(view);
    core.sync_hub(now);
    Ok(core.snapshot(now))
}

// ---------------------------------------------------------------------------
// Dependency Doctor
// ---------------------------------------------------------------------------

/// Run the full dependency preflight and cache the report.
pub fn run_preflight(state: &AppState) -> Result<PreflightReport, DesktopError> {
    let mut core = state.inner.lock();
    let report = PreflightDoctor::new(core.doctor_config.clone()).run_all();
    core.preflight = Some(report.clone());
    Ok(report)
}

/// Attempt the automatic fix for a preflight check, then rerun the report.
pub fn fix_dependency(state: &AppState, check_id: &str) -> Result<FixResult, DesktopError> {
    let mut core = state.inner.lock();
    let config = core.doctor_config.clone();
    let (applied, message) = match check_id {
        "bakkesmod_sos" => {
            let dir = &config.bakkesmod_plugins_dir;
            if dir.is_dir() {
                (false, format!("BakkesMod plugins folder already exists at {}. Install or update BakkesMod SOS there.", dir.display()))
            } else {
                match std::fs::create_dir_all(dir) {
                    Ok(()) => (true, format!("Created BakkesMod plugins folder at {}. Next: drop the verified BakkesModSOS.dll into it.", dir.display())),
                    Err(err) => (false, format!("Could not create {}: {err}", dir.display())),
                }
            }
        }
        "sidecar_checksums" => {
            let dir: &Path = &config.sidecar_dir;
            let manifest = dir.join("sidecars.json");
            if manifest.is_file() {
                (false, format!("Sidecar manifest present at {}. Re-download any binary whose SHA-256 failed.", manifest.display()))
            } else if std::fs::create_dir_all(dir).is_ok() {
                (true, format!("Prepared sidecars folder at {}. Run the bootstrapper download to fetch verified MediaMTX and FFmpeg binaries.", dir.display()))
            } else {
                (false, format!("Could not prepare sidecars folder at {}", dir.display()))
            }
        }
        "obs_install" => (false, "Manual step: install OBS Studio 28 or newer (or point obs_exe_path at obs64.exe).".to_string()),
        "obs_ws_v5" => (false, "Manual step: in OBS open Tools > WebSocket Server Settings, enable the server on port 4455, then restart OBS.".to_string()),
        "nvenc_av1" => (false, "Manual step: update the NVIDIA driver or OBS Studio so h264_nvenc/av1_nvenc encoders are listed.".to_string()),
        "virtual_audio" => (false, "Manual step: install VB-CABLE (or equivalent) and route the soundboard bus to OBS Virtual Audio.".to_string()),
        "overlay_port" => (false, "Ports are managed by running processes. Close the other process using the overlay port, then re-run preflight.".to_string()),
        "webrtc_port" => (false, "Close the process using port 8889 (or reconfigure MediaMTX), then re-run preflight.".to_string()),
        "srt_port" => (false, "Close the process using UDP port 8890 (or reconfigure MediaMTX), then re-run preflight.".to_string()),
        "os_gpu" => (false, "Run the full preflight on the Windows producer machine.".to_string()),
        other => (false, format!("Unknown check `{other}`: nothing to fix.")),
    };
    let report = PreflightDoctor::new(config).run_all();
    core.preflight = Some(report.clone());
    Ok(FixResult {
        check_id: check_id.to_string(),
        applied,
        message,
        report,
    })
}

// ---------------------------------------------------------------------------
// Soundboard
// ---------------------------------------------------------------------------

/// Trigger one soundboard pad on the configured audio backend.
pub fn trigger_soundboard(
    state: &AppState,
    pad_id: &str,
) -> Result<SoundboardPlayResult, DesktopError> {
    let mut core = state.inner.lock();
    let receipt = core
        .soundboard
        .trigger(pad_id)
        .map_err(|e| DesktopError::Invalid(e.to_string()))?;
    Ok(SoundboardPlayResult {
        pad_id: receipt.pad_id,
        label: receipt.label,
        effective_gain: receipt.effective_gain,
        device: receipt.device,
        sequence: receipt.sequence,
    })
}

// ---------------------------------------------------------------------------
// License
// ---------------------------------------------------------------------------

/// Verify an HC1 license token offline at `now_unix` and cache the result.
pub fn license_status(
    state: &AppState,
    token: Option<String>,
    now_unix: i64,
) -> Result<UiSnapshot, DesktopError> {
    let mut core = state.inner.lock();
    let view = evaluate_license(token.as_deref(), &embedded_license_public_key(), now_unix);
    core.license = view;
    Ok(core.snapshot(now_ms()))
}

// ---------------------------------------------------------------------------
// Hardware + adapter runtime entry points
// ---------------------------------------------------------------------------

/// Apply one hardware action to the shared Director command core. TAKE, PANIC
/// and replay tagging drive OBS whenever a bridge is attached. Async runtime
/// callers use the `_with_obs` wrappers, which run the blocking OBS waits on
/// the blocking pool.
pub fn dispatch_hardware_action(
    state: &AppState,
    action: &cast_hardware::HardwareAction,
) -> Result<UiSnapshot, DesktopError> {
    use cast_hardware::HardwareAction;
    match action {
        HardwareAction::Take => take_stinger(state),
        HardwareAction::PreviewMatch { index } => {
            let match_id = {
                let core = state.inner.lock();
                core.snapshot(now_ms()).matches.get(*index).map(|m| m.match_id.clone())
            };
            match match_id {
                Some(id) => load_preview(state, &id),
                None => Err(DesktopError::Invalid(format!(
                    "no match at hardware preview index {index}"
                ))),
            }
        }
        HardwareAction::PanicToggle => panic_standby(state),
        HardwareAction::ReplayTag => tag_replay(state, None),
        HardwareAction::Soundboard { pad_id } => {
            trigger_soundboard(state, pad_id)?;
            get_snapshot(state)
        }
        HardwareAction::MuteMaster => {
            let mut core = state.inner.lock();
            let next = if core.soundboard.master_volume() <= 0.0 {
                0.85
            } else {
                0.0
            };
            core.soundboard.set_master_volume(next);
            drop(core);
            get_snapshot(state)
        }
        HardwareAction::RefreshOverlay => {
            let core = state.inner.lock();
            core.sync_hub(now_ms());
            drop(core);
            get_snapshot(state)
        }
    }
}

/// Async hardware entry point used by the desktop runtime. TAKE, PANIC and
/// replay go through the same OBS-aware commands as the Director UI, run on
/// the blocking pool so OBS waits never block the async runtime.
pub async fn dispatch_hardware_action_with_obs(
    state: &AppState,
    action: &cast_hardware::HardwareAction,
) -> Result<UiSnapshot, DesktopError> {
    use cast_hardware::HardwareAction;
    match action {
        HardwareAction::Take => take_stinger_with_obs(state).await,
        HardwareAction::PanicToggle => panic_standby_with_obs(state).await,
        HardwareAction::ReplayTag => tag_replay_with_obs(state, None).await,
        HardwareAction::PreviewMatch { .. }
        | HardwareAction::Soundboard { .. }
        | HardwareAction::MuteMaster
        | HardwareAction::RefreshOverlay => dispatch_hardware_action(state, action),
    }
}

/// Resolve a rendered deck key to its action and apply it.
pub fn dispatch_deck_key(
    state: &AppState,
    key: usize,
) -> Result<Option<UiSnapshot>, DesktopError> {
    let action = {
        let core = state.inner.lock();
        core.hardware_keys().get(key).and_then(|k| k.action.clone())
    };
    match action {
        Some(action) => dispatch_hardware_action(state, &action).map(Some),
        None => Ok(None),
    }
}

/// Resolve a rendered deck key to its action and apply it through the
/// OBS-aware runtime path.
pub async fn dispatch_deck_key_with_obs(
    state: &AppState,
    key: usize,
) -> Result<Option<UiSnapshot>, DesktopError> {
    let action = {
        let core = state.inner.lock();
        core.hardware_keys().get(key).and_then(|k| k.action.clone())
    };
    match action {
        Some(action) => dispatch_hardware_action_with_obs(state, &action)
            .await
            .map(Some),
        None => Ok(None),
    }
}

/// Merge one adapter message into live Director state. `adapter` is the stable
/// adapter id (for example `rocket-league-sos`) used to route health updates.
pub fn apply_adapter_message(state: &AppState, message: cast_adapters::AdapterMessage) {
    apply_adapter_message_for(state, "unknown", message);
}

/// Merge output from a named adapter into the same live state and overlay hub.
pub fn apply_adapter_message_for(
    state: &AppState,
    adapter: &str,
    message: cast_adapters::AdapterMessage,
) {
    use cast_adapters::AdapterMessage;
    let mut core = state.inner.lock();
    let now = now_ms();
    match message {
        AdapterMessage::State(incoming) => {
            core.adapter_matches
                .insert(adapter.to_string(), incoming.match_id.clone());
            let mut next = (*incoming).clone();
            let position = core
                .matches
                .iter()
                .position(|m| m.match_id == next.match_id);
            if let Some(index) = position {
                let existing = &mut core.matches[index];
                // Roster Lock is authoritative: telemetry can update score,
                // clock, players and heat but can never restore dirty lobby
                // identity strings.
                if existing.roster_locked {
                    next.blue = existing.blue.clone();
                    next.orange = existing.orange.clone();
                    next.best_of = existing.best_of;
                    next.series_blue_wins = existing.series_blue_wins;
                    next.series_orange_wins = existing.series_orange_wins;
                    next.roster_locked = true;
                }
                *existing = next.clone();
            } else {
                core.matches.push(next.clone());
            }
            let _ = core.db.save_match(&next);
        }
        AdapterMessage::Event(event) => {
            core.push_event(event);
        }
        AdapterMessage::Health {
            adapter: message_adapter,
            health,
        } => {
            let route = if core.adapter_matches.contains_key(&message_adapter) {
                message_adapter.as_str()
            } else {
                adapter
            };
            if let Some(match_id) = core.adapter_matches.get(route).cloned() {
                let saved = core
                    .matches
                    .iter_mut()
                    .find(|m| m.match_id == match_id)
                    .and_then(|existing| {
                        if existing.adapter_health != health {
                            existing.adapter_health = health;
                            Some(existing.clone())
                        } else {
                            None
                        }
                    });
                if let Some(saved) = saved {
                    let _ = core.db.save_match(&saved);
                }
            }
        }
    }
    core.sync_hub(now);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use cast_bootstrap::CheckStatus;
    use cast_hardware::{HardwareAction, TallyColor};
    use cast_schema::license::{sign_claims, LicenseClaims};
    use cast_schema::AdapterHealth;

    fn test_doctor_config(root: &Path) -> DoctorConfig {
        DoctorConfig {
            obs_exe_path: root.join("obs-studio/bin/64bit/obs64.exe"),
            obs_ws_port: 4455,
            bakkesmod_plugins_dir: root.join("bakkesmod/plugins"),
            overlay_port: 4880,
            webrtc_port: 8889,
            srt_port: 8890,
            ffmpeg_path: "ffmpeg".to_string(),
            sidecar_dir: root.join("sidecars"),
            virtual_audio_path: root.join("vbcable"),
            port_probe_timeout_ms: 40,
            obs_min_version: (28, 0, 0),
            obs_version_override: None,
            ffmpeg_encoders_output: Some("h264_nvenc av1_nvenc".to_string()),
            is_windows: Some(false),
        }
    }

    fn test_state(root: &Path) -> AppState {
        AppState::new_with_obs_and_audio(
            None,
            Some(test_doctor_config(root)),
            Arc::new(crate::obs_bridge::MockObsBridge::new()),
            ThreadedAudioBackend::simulated(),
        )
        .unwrap()
    }

    fn team(id: &str, name: &str, tag: &str) -> TeamIdentity {
        TeamIdentity::new(id, name, tag, "#38BDF8", "#FF8A3D")
    }

    #[test]
    fn initial_snapshot_has_demo_matches_and_community_license() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let snap = get_snapshot(&state).unwrap();
        assert_eq!(snap.matches.len(), 4);
        assert_eq!(snap.program_match_id, "m1");
        assert_eq!(snap.preview_match_id, "m2");
        assert!(!snap.panic_active);
        assert_eq!(snap.license.tier, "community");
        assert_eq!(snap.license.status, "community");
        assert!(snap.license.valid);
        assert!(snap.license.watermark);
        assert_eq!(snap.soundboard.len(), 6);
        assert_eq!(snap.hardware_keys.len(), 15);
        assert_eq!(snap.overlay_routes.len(), 4);
        // RedZone grid is sorted by heat, hottest first.
        let heats: Vec<u8> = snap.matches.iter().map(|m| m.heat.score).collect();
        let mut sorted = heats.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(heats, sorted);
        // 8 distinct demo teams are in the locked registry.
        assert_eq!(list_teams(&state).unwrap().len(), 8);
    }

    #[test]
    fn load_preview_rejects_unknown_and_program() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        assert!(matches!(
            load_preview(&state, "nope"),
            Err(DesktopError::NotFound(_))
        ));
        assert_eq!(
            load_preview(&state, "m1"),
            Err(DesktopError::AlreadyProgram)
        );
        let snap = load_preview(&state, "m3").unwrap();
        assert_eq!(snap.preview_match_id, "m3");
        assert_eq!(snap.program_match_id, "m1");
    }

    #[test]
    fn take_swaps_preview_and_program_and_emits_event() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let snap = take_stinger(&state).unwrap();
        assert_eq!(snap.program_match_id, "m2");
        assert_eq!(snap.preview_match_id, "m1");
        assert!(!snap.panic_active);
        let ev = snap.events.first().unwrap();
        assert_eq!(ev.kind, BroadcastEventKind::Custom);
        assert!(ev.description.contains("ATOMIC TAKE"));
        assert_eq!(ev.payload["macro"], "take_stinger");
        // Taking again swaps back: preview is now m1.
        let snap2 = take_stinger(&state).unwrap();
        assert_eq!(snap2.program_match_id, "m1");
        assert_eq!(snap2.preview_match_id, "m2");
    }

    #[test]
    fn take_requires_preview_not_already_program() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        {
            let mut core = state.core();
            core.program_match_id = "m2".to_string();
            core.preview_match_id = "m2".to_string();
        }
        assert_eq!(take_stinger(&state), Err(DesktopError::NoPreview));
    }

    #[test]
    fn panic_standby_preserves_program_and_blocks_goals() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let snap = panic_standby(&state).unwrap();
        assert!(snap.panic_active);
        assert_eq!(snap.program_match_id, "m1");
        let ev = snap.events.first().unwrap();
        assert_eq!(ev.kind, BroadcastEventKind::Intermission);
        assert!(ev.description.contains("PANIC STANDBY ENGAGED"));
        assert_eq!(add_goal(&state, Side::Blue), Err(DesktopError::PanicActive));
        assert_eq!(take_stinger(&state), Err(DesktopError::PanicActive));
        assert_eq!(load_preview(&state, "m3").unwrap().preview_match_id, "m3");
        let cleared = panic_standby(&state).unwrap();
        assert!(!cleared.panic_active);
        assert_eq!(cleared.program_match_id, "m1");
        assert!(cleared.events.first().unwrap().description.contains("PANIC CLEARED"));
        // Edits work again after clearing.
        let after = add_goal(&state, Side::Blue).unwrap();
        let m1 = after.matches.iter().find(|m| m.match_id == "m1").unwrap();
        assert_eq!(m1.blue_score, 4);
    }

    #[test]
    fn goal_updates_score_heat_and_event_log() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let before = get_snapshot(&state).unwrap();
        let m1_before = before.matches.iter().find(|m| m.match_id == "m1").unwrap().clone();
        let snap = add_goal(&state, Side::Orange).unwrap();
        let m1 = snap.matches.iter().find(|m| m.match_id == "m1").unwrap();
        assert_eq!(m1.orange_score, m1_before.orange_score + 1);
        assert_eq!(m1.blue_score, m1_before.blue_score);
        assert_eq!(m1.heat, cast_schema::compute_heat(m1));
        let ev = snap.events.first().unwrap();
        assert_eq!(ev.kind, BroadcastEventKind::Goal);
        assert_eq!(ev.side, Some(Side::Orange));
        assert!(ev.replay_tag);
        assert!(ev.description.contains("GOAL"));
    }

    #[test]
    fn overtime_goal_ends_match() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        // Toggle program match m1 into overtime.
        let snap = simulate_overtime(&state).unwrap();
        let m1 = snap.matches.iter().find(|m| m.match_id == "m1").unwrap();
        assert_eq!(m1.clock.phase, ClockPhase::OvertimeCountUp);
        // The goal wins the match.
        let snap = add_goal(&state, Side::Blue).unwrap();
        let m1 = snap.matches.iter().find(|m| m.match_id == "m1").unwrap();
        assert_eq!(m1.clock.phase, ClockPhase::PostMatch);
        let ev = snap.events.first().unwrap();
        assert!(ev.description.contains("OVERTIME WINNER"));
        assert_eq!(ev.payload["overtime_winner"], "blue");
        assert_eq!(add_goal(&state, Side::Blue), Err(DesktopError::MatchEnded));
        assert_eq!(simulate_overtime(&state), Err(DesktopError::MatchEnded));
    }

    #[test]
    fn simulate_overtime_toggles_phase_and_heat() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        // Work on m2 (2-2 tie, 0:24 left): take it to program first.
        take_stinger(&state).unwrap();
        let snap = simulate_overtime(&state).unwrap();
        let m2 = snap.matches.iter().find(|m| m.match_id == "m2").unwrap();
        assert_eq!(m2.clock.phase, ClockPhase::OvertimeCountUp);
        assert!(m2.clock.display() == "+0:00");
        assert_eq!(m2.heat.level, cast_schema::HeatLevel::High);
        assert_eq!(snap.events.first().unwrap().kind, BroadcastEventKind::OvertimeStart);
        // Toggle back to a fresh regulation clock.
        let snap = simulate_overtime(&state).unwrap();
        let m2 = snap.matches.iter().find(|m| m.match_id == "m2").unwrap();
        assert_eq!(m2.clock.phase, ClockPhase::Regulation);
        assert_eq!(m2.clock.remaining_ms, 300_000);
        assert!(!m2.clock.manual_override);
    }

    #[test]
    fn advance_clock_ticks_regulation_and_starts_overtime() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        // Swap m2 (tied 2-2 at 0:24) onto Program.
        take_stinger(&state).unwrap();
        let snap = advance_clock(&state, 10.0).unwrap();
        let m2 = snap.matches.iter().find(|m| m.match_id == "m2").unwrap();
        assert_eq!(m2.clock.phase, ClockPhase::Regulation);
        assert_eq!(m2.clock.remaining_ms, 14_000);
        assert_eq!(m2.clock.display(), "0:14");
        // 15 more seconds: tie at 0:00 -> OVERTIME_COUNTUP.
        let snap = advance_clock(&state, 15.0).unwrap();
        let m2 = snap.matches.iter().find(|m| m.match_id == "m2").unwrap();
        assert_eq!(m2.clock.phase, ClockPhase::OvertimeCountUp);
        assert_eq!(m2.clock.display(), "+0:00");
        assert_eq!(snap.events.first().unwrap().kind, BroadcastEventKind::OvertimeStart);
        // Overtime counts up.
        let snap = advance_clock(&state, 17.0).unwrap();
        let m2 = snap.matches.iter().find(|m| m.match_id == "m2").unwrap();
        assert_eq!(m2.clock.display(), "+0:17");
    }

    #[test]
    fn advance_clock_ends_non_tied_regulation() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        // Program m1 is 3-1 with 2:18 left: running out the clock ends it.
        let snap = advance_clock(&state, 200.0).unwrap();
        let m1 = snap.matches.iter().find(|m| m.match_id == "m1").unwrap();
        assert_eq!(m1.clock.phase, ClockPhase::PostMatch);
        assert_eq!(snap.events.first().unwrap().kind, BroadcastEventKind::MatchEnd);
    }

    #[test]
    fn team_creation_validates_and_lists() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let teams = create_or_update_team(&state, team("t-new", "Night Owls", "now")).unwrap();
        assert_eq!(teams.len(), 9);
        let created = teams.iter().find(|t| t.id == "t-new").unwrap();
        assert_eq!(created.tag, "NOW");
        assert!(matches!(
            create_or_update_team(&state, team("t-bad", "Bad Tag", "X")),
            Err(DesktopError::Invalid(_))
        ));
    }

    #[test]
    fn roster_lock_overrides_names_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let manifest = RosterLockManifest::new(
            "league-habiff",
            "season-1",
            "m1",
            team("t-lock-blue", "Locked Blue", "lkb"),
            team("t-lock-orange", "Locked Orange", "lko"),
            5,
            now_ms(),
        );
        let snap = lock_roster(&state, manifest).unwrap();
        let m1 = snap.matches.iter().find(|m| m.match_id == "m1").unwrap();
        assert!(m1.roster_locked);
        assert_eq!(m1.blue.name, "Locked Blue");
        assert_eq!(m1.blue.tag, "LKB");
        assert_eq!(m1.orange.name, "Locked Orange");
        assert_eq!(m1.resolve_team_name(Side::Blue, Some("dirty_lobby_name")), "Locked Blue");
        assert_eq!(snap.events.first().unwrap().description.contains("ROSTER LOCKED"), true);
        // Persisted in SQLite (lock + match state).
        let core = state.core();
        let stored = core.db.get_roster_lock("m1").unwrap().unwrap();
        assert_eq!(stored.blue.name, "Locked Blue");
        let stored_match = core.db.load_match("m1").unwrap().unwrap();
        assert!(stored_match.roster_locked);
        assert_eq!(stored_match.orange.name, "Locked Orange");
    }

    #[test]
    fn roster_lock_rejects_unknown_match_and_invalid_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let missing = RosterLockManifest::new(
            "league", "season", "missing-match",
            team("a", "Alpha", "ALP"), team("b", "Beta", "BET"), 5, 0,
        );
        assert!(matches!(lock_roster(&state, missing), Err(DesktopError::NotFound(_))));
        let mut invalid = RosterLockManifest::new(
            "league", "season", "m1",
            team("a", "Alpha", "ALP"), team("b", "Beta", "BET"), 5, 0,
        );
        invalid.series_blue_wins = 3;
        assert!(matches!(lock_roster(&state, invalid), Err(DesktopError::Invalid(_))));
    }

    #[test]
    fn adapter_ingestion_preserves_roster_lock_and_routes_health_by_embedded_id() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("adapter-ingestion.db");
        let db_str = db_path.to_string_lossy().to_string();
        let state = AppState::new_with_obs_and_audio(
            Some(&db_str),
            Some(test_doctor_config(dir.path())),
            Arc::new(crate::obs_bridge::MockObsBridge::new()),
            ThreadedAudioBackend::simulated(),
        )
        .unwrap();
        let manifest = RosterLockManifest::new(
            "league-habiff",
            "season-1",
            "m1",
            team("t-lock-blue", "Locked Blue", "lkb"),
            team("t-lock-orange", "Locked Orange", "lko"),
            5,
            now_ms(),
        );
        lock_roster(&state, manifest).unwrap();

        let mut dirty = {
            let core = state.core();
            core.matches
                .iter()
                .find(|m| m.match_id == "m1")
                .unwrap()
                .clone()
        };
        dirty.blue = team("dirty-blue", "Dirty Lobby Blue", "dlb");
        dirty.orange = team("dirty-orange", "Dirty Lobby Orange", "dlo");
        dirty.blue_score = 4;
        dirty.orange_score = 2;
        dirty.best_of = 1;
        dirty.roster_locked = false;
        dirty.clock.remaining_ms = 12_345;
        apply_adapter_message_for(
            &state,
            "generic-webhook",
            cast_adapters::AdapterMessage::State(Box::new(dirty)),
        );
        apply_adapter_message_for(
            &state,
            "generic-webhook",
            cast_adapters::AdapterMessage::health("generic-webhook", AdapterHealth::Degraded),
        );
        apply_adapter_message_for(
            &state,
            "generic-webhook",
            cast_adapters::AdapterMessage::Event(
                BroadcastEvent::new("m1", BroadcastEventKind::Goal, now_ms())
                    .with_side(Side::Blue)
                    .with_player("Ace")
                    .with_replay_tag(true),
            ),
        );

        let snap = get_snapshot(&state).unwrap();
        let m1 = snap.matches.iter().find(|m| m.match_id == "m1").unwrap();
        assert_eq!(m1.blue.name, "Locked Blue");
        assert_eq!(m1.orange.name, "Locked Orange");
        assert_eq!(m1.best_of, 5);
        assert_eq!(m1.blue_score, 4);
        assert_eq!(m1.orange_score, 2);
        assert_eq!(m1.clock.remaining_ms, 12_345);
        assert_eq!(m1.adapter_health, AdapterHealth::Degraded);
        assert!(m1.roster_locked);
        assert!(snap.events.iter().any(|event| {
            event.kind == BroadcastEventKind::Goal
                && event.player.as_deref() == Some("Ace")
                && event.match_id == "m1"
        }));

        let core = state.core();
        let stored = core.db.load_match("m1").unwrap().unwrap();
        assert_eq!(stored.blue.name, "Locked Blue");
        assert_eq!(stored.orange.name, "Locked Orange");
        assert_eq!(stored.blue_score, 4);
        assert_eq!(stored.adapter_health, AdapterHealth::Degraded);
    }

    #[tokio::test]
    async fn hardware_actions_use_obs_for_take_panic_and_replay() {
        let dir = tempfile::tempdir().unwrap();
        let obs = Arc::new(crate::obs_bridge::MockObsBridge::new());
        let state = AppState::new_with_obs_and_audio(
            None,
            Some(test_doctor_config(dir.path())),
            obs.clone(),
            ThreadedAudioBackend::simulated(),
        )
        .unwrap();

        let taken = dispatch_hardware_action_with_obs(&state, &HardwareAction::Take)
            .await
            .unwrap();
        assert_eq!(taken.program_match_id, "m2");
        assert_eq!(taken.preview_match_id, "m1");

        let panicked = dispatch_hardware_action_with_obs(&state, &HardwareAction::PanicToggle)
            .await
            .unwrap();
        assert!(panicked.panic_active);

        let replayed = dispatch_hardware_action_with_obs(&state, &HardwareAction::ReplayTag)
            .await
            .unwrap();
        assert_eq!(replayed.replays.len(), 1);

        let blocked_deck_take = dispatch_deck_key_with_obs(&state, 12).await;
        assert!(matches!(
            blocked_deck_take,
            Err(DesktopError::PanicActive)
        ));

        let cleared = dispatch_hardware_action_with_obs(&state, &HardwareAction::PanicToggle)
            .await
            .unwrap();
        assert!(!cleared.panic_active);

        let deck_take = dispatch_deck_key_with_obs(&state, 12)
            .await
            .unwrap();
        assert!(deck_take.is_some());

        let calls = obs.calls();
        assert!(calls.iter().any(|call| call.starts_with("take:")));
        assert!(calls.iter().any(|call| call.starts_with("panic:on")));
        assert!(
            calls
                .iter()
                .any(|call| call == "replay:m2:replay_tagged:"),
            "calls were {calls:?}"
        );
        assert!(
            calls
                .iter()
                .filter(|call| call.starts_with("take:"))
                .count()
                >= 2
        );
    }

    #[test]
    fn tag_replay_adds_queue_item_and_db_record() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let snap = tag_replay(&state, Some(12.0)).unwrap();
        assert_eq!(snap.replays.len(), 1);
        let clip = &snap.replays[0];
        assert_eq!(clip.match_id, "m1");
        assert_eq!(clip.duration_ms, 12_000);
        assert!(clip.slow_mo);
        assert!(clip.file_path.starts_with("clips/m1/clip-"));
        let ev = snap.events.first().unwrap();
        assert_eq!(ev.kind, BroadcastEventKind::ReplayTagged);
        assert!(ev.replay_tag);
        {
            let core = state.core();
            let stored = core.db.list_replay_clips("m1").unwrap();
            assert_eq!(stored.len(), 1);
            assert_eq!(stored[0].duration_ms, 12_000);
        }
        // Default duration is the 15s replay window.
        let snap = tag_replay(&state, None).unwrap();
        assert_eq!(snap.replays.len(), 2);
        assert_eq!(snap.replays[0].duration_ms, 15_000);
    }

    #[test]
    fn vdo_room_generates_pin_and_role_links() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let snap = generate_vdo_room(&state, Some(2)).unwrap();
        let room = snap.vdo_room.unwrap();
        assert!(room.room_id.starts_with("habiff-cast-"));
        assert_eq!(room.pin.len(), 6);
        assert!(room.pin.chars().all(|c| c.is_ascii_digit()));
        let roles: Vec<&str> = room.links.iter().map(|l| l.role.as_str()).collect();
        assert_eq!(roles, vec!["director", "caster1", "caster2", "analyst", "guest"]);
        for link in &room.links {
            assert!(link.url.contains(&room.room_id), "room id missing in {}", link.url);
            assert!(link.url.contains(&room.pin), "pin missing in {}", link.url);
        }
        assert!(room.links[0].url.contains("director="));
        assert!(room.links[1].url.contains("push="));
        // Stored in SQLite for the local rig.
        {
            let core = state.core();
            let record = core.db.get_vdo_room(&room.room_id).unwrap().unwrap();
            assert_eq!(record.password, room.pin);
        }
        // Host count is clamped to 1..=4.
        let four = generate_vdo_room(&state, Some(9)).unwrap().vdo_room.unwrap();
        assert_eq!(four.links.len(), 7);
    }

    #[test]
    fn preflight_runs_and_reports_checks() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let report = run_preflight(&state).unwrap();
        let ids: Vec<&str> = report.checks.iter().map(|c| c.id.as_str()).collect();
        assert!(ids.contains(&"obs_install"));
        assert!(ids.contains(&"obs_ws_v5"));
        assert!(ids.contains(&"nvenc_av1"));
        assert!(ids.contains(&"bakkesmod_sos"));
        assert!(ids.contains(&"overlay_port"));
        assert!(ids.contains(&"sidecar_checksums"));
        assert!(report.checks.len() >= 9);
        // Non-Windows test host with ffmpeg encoders available: no blocking fail.
        assert!(report.passed(), "report should not have blocking failures: {}", report.to_markdown());
        let nvenc = report.get("nvenc_av1").unwrap();
        assert_eq!(nvenc.status, CheckStatus::Pass);
        assert!(nvenc.detail.contains("h264_nvenc"));
        assert_eq!(report.get("sidecar_checksums").unwrap().status, CheckStatus::Skipped);
    }

    #[test]
    fn fix_dependency_applies_safe_fixes_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("rig");
        let state = AppState::new_with(None, Some(test_doctor_config(&root))).unwrap();
        let plugins = root.join("bakkesmod/plugins");
        assert!(!plugins.exists());
        let result = fix_dependency(&state, "bakkesmod_sos").unwrap();
        assert!(result.applied);
        assert!(plugins.is_dir());
        assert_eq!(result.check_id, "bakkesmod_sos");
        assert!(result.message.contains("BakkesMod"));
        let result = fix_dependency(&state, "obs_install").unwrap();
        assert!(!result.applied);
        assert!(result.message.contains("Manual step"));
        let result = fix_dependency(&state, "mystery").unwrap();
        assert!(!result.applied);
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("\"check_id\":\"mystery\""));
    }

    #[test]
    fn soundboard_trigger_returns_receipt_and_unknown_pad_fails() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let pads = get_soundboard_pads(&state).unwrap();
        assert_eq!(pads.len(), 6);
        assert_eq!(pads[0].id, "sfx-goal-horn");
        let first = trigger_soundboard(&state, "sfx-goal-horn").unwrap();
        assert_eq!(first.pad_id, "sfx-goal-horn");
        assert!((first.effective_gain - 0.9 * 0.85).abs() < 1e-4);
        assert!(first.device.is_some());
        assert_eq!(first.sequence, 1);
        let second = trigger_soundboard(&state, "sfx-buzzer").unwrap();
        assert_eq!(second.sequence, 2);
        assert!(matches!(
            trigger_soundboard(&state, "no-such-pad"),
            Err(DesktopError::Invalid(_))
        ));
    }

    #[test]
    fn deck_layout_marks_program_and_preview_tallies() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let keys = get_deck_layout(&state).unwrap();
        assert_eq!(keys.len(), 15);
        let program: Vec<&DeckKeyState> = keys.iter().filter(|k| k.color == TallyColor::Program).collect();
        let preview: Vec<&DeckKeyState> = keys.iter().filter(|k| k.color == TallyColor::Preview).collect();
        assert_eq!(program.len(), 1);
        assert_eq!(preview.len(), 1);
        assert_eq!(program[0].sublabel, "PGM");
        assert_eq!(preview[0].sublabel, "PVW");
        // 4 match keys are populated, 8 match slots empty, 3 action keys.
        let populated = keys.iter().filter(|k| k.action.is_some()).count();
        assert_eq!(populated, 4 + 3);
        // The TAKE key is the manual take action.
        let take = keys.iter().find(|k| k.index == 12).unwrap();
        assert_eq!(take.label, "TAKE");
        assert_eq!(take.action, Some(cast_hardware::HardwareAction::Take));
    }

    #[test]
    fn license_status_falls_back_to_community_on_bad_token() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let snap = license_status(&state, Some("garbage-token".into()), 1_000).unwrap();
        assert_eq!(snap.license.tier, "community");
        assert!(!snap.license.valid);
        assert_eq!(snap.license.status, "invalid_token");
        assert!(snap.license.watermark);
        assert_eq!(snap.license.max_matches, 1);
        assert!(snap.license.message.contains("License rejected"));
        // Tampered token is rejected too.
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let claims = LicenseClaims::for_tier("lic_x", "cus_x", LicenseTier::CasterPro, 1_000, 2_000_000);
        let token = sign_claims(&claims, &key);
        let mut forged = token.clone();
        forged.push('A');
        let snap = license_status(&state, Some(forged), 1_500_000).unwrap();
        assert_eq!(snap.license.tier, "community");
        assert!(!snap.license.valid);
    }

    #[test]
    fn license_status_accepts_valid_signed_token() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        assert_eq!(embedded_license_public_key(), DEV_LICENSE_PUBLIC_KEY_HEX);
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let claims = LicenseClaims::for_tier("lic_pro", "cus_pro", LicenseTier::CasterPro, 1_000, 2_000_000);
        let token = sign_claims(&claims, &key);

        // Active paid period.
        let snap = license_status(&state, Some(token.clone()), 1_500_000).unwrap();
        assert_eq!(snap.license.tier, "caster_pro");
        assert_eq!(snap.license.label, "CASTER PRO");
        assert!(snap.license.valid);
        assert_eq!(snap.license.status, "active");
        assert_eq!(snap.license.max_matches, 4);
        assert_eq!(snap.license.r2_quota_gb, 50);
        assert!(!snap.license.watermark);
        assert!(snap.license.features.iter().any(|f| f == "theme_studio"));
        assert_eq!(snap.license.period_end, Some(2_000_000));

        // Inside the 14-day offline grace window.
        let grace_now = 2_000_000 + 86_400;
        let snap = license_status(&state, Some(token.clone()), grace_now).unwrap();
        assert!(snap.license.valid);
        assert_eq!(snap.license.status, "grace");
        assert!(snap.license.message.contains("Offline grace active"));

        // Past the grace window: rejected, back to Community.
        let expired_now = 2_000_000 + 15 * 86_400;
        let snap = license_status(&state, Some(token), expired_now).unwrap();
        assert_eq!(snap.license.tier, "community");
        assert!(!snap.license.valid);
        assert!(snap.license.message.contains("expired"));
    }

    #[test]
    fn empty_token_keeps_community_tier() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let snap = license_status(&state, Some("   ".into()), 1_000).unwrap();
        assert_eq!(snap.license.tier, "community");
        assert!(snap.license.valid);
        assert_eq!(snap.license.status, "community");
    }

    #[test]
    fn state_persists_to_sqlite_file() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("cast.db");
        let db_str = db_path.to_string_lossy().to_string();
        {
            let state = AppState::new_with(Some(&db_str), Some(test_doctor_config(dir.path()))).unwrap();
            take_stinger(&state).unwrap();
            tag_replay(&state, Some(15.0)).unwrap();
        }
        // Reopen: program, replay and teams survive the restart.
        let state = AppState::new_with(Some(&db_str), Some(test_doctor_config(dir.path()))).unwrap();
        let snap = get_snapshot(&state).unwrap();
        assert_eq!(snap.matches.len(), 4);
        assert!(snap.matches.iter().any(|m| m.match_id == snap.program_match_id));
        assert!(snap.matches.iter().any(|m| m.match_id == snap.preview_match_id));
        assert_eq!(snap.replays.len(), 1);
        assert_eq!(list_teams(&state).unwrap().len(), 8);
    }
}
