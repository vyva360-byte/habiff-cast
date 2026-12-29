//! Local SQLite repository (rusqlite). Offline-first mirror of the league
//! registry: teams, rosters, matches, event history, VDO rooms, replay clips
//! and soundboard pads.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::clock::ClockPhase;
use crate::events::{BroadcastEvent, BroadcastEventKind};
use crate::types::{MatchState, RosterLockManifest, Side, TeamIdentity};

/// Database errors.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid data: {0}")]
    Invalid(String),
}

const SCHEMA_SQL: &str = r#"
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS leagues (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS seasons (
    id TEXT PRIMARY KEY,
    league_id TEXT NOT NULL,
    name TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS teams (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    tag TEXT NOT NULL,
    primary_color TEXT NOT NULL,
    secondary_color TEXT NOT NULL,
    logo_url TEXT,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS roster_locks (
    match_id TEXT PRIMARY KEY,
    league_id TEXT NOT NULL,
    manifest_json TEXT NOT NULL,
    locked_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS matches (
    id TEXT PRIMARY KEY,
    game_json TEXT NOT NULL,
    best_of INTEGER NOT NULL,
    state_json TEXT NOT NULL,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER
);

CREATE TABLE IF NOT EXISTS match_events (
    id TEXT PRIMARY KEY,
    match_id TEXT NOT NULL,
    ts_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    side TEXT,
    player TEXT,
    description TEXT NOT NULL,
    replay_tag INTEGER NOT NULL DEFAULT 0,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_match_events_match ON match_events(match_id, ts_ms);

CREATE TABLE IF NOT EXISTS vdo_rooms (
    room_id TEXT PRIMARY KEY,
    password TEXT NOT NULL,
    director_url TEXT NOT NULL,
    config_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS replay_clips (
    id TEXT PRIMARY KEY,
    match_id TEXT NOT NULL,
    event_id TEXT,
    file_path TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    slow_mo INTEGER NOT NULL DEFAULT 0,
    r2_key TEXT,
    created_at_ms INTEGER NOT NULL
);

-- Durable replay handoff. A tag is written here before OBS is asked to save;
-- Pro (or the free local path) claims pending rows and reports completion.
-- A crash between OBS SaveReplayBuffer and completion leaves a recoverable row.
CREATE TABLE IF NOT EXISTS replay_outbox (
    id TEXT PRIMARY KEY,
    match_id TEXT NOT NULL,
    event_id TEXT,
    event_type TEXT NOT NULL,
    player TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    saved_path TEXT,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_replay_outbox_pending
    ON replay_outbox(status, created_at_ms);

CREATE TABLE IF NOT EXISTS soundboard_pads (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    file_path TEXT NOT NULL,
    gain REAL NOT NULL DEFAULT 1.0,
    hotkey TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0
);

-- Persistent storage for HC1 license tokens
CREATE TABLE IF NOT EXISTS license_token (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    token TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
"#;

/// VDO.Ninja room record (director link password stays local).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VdoRoomRecord {
    pub room_id: String,
    pub password: String,
    pub director_url: String,
    pub config_json: String,
    pub created_at_ms: i64,
}

/// Saved replay clip metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayClipRecord {
    pub id: String,
    pub match_id: String,
    pub event_id: Option<String>,
    pub file_path: String,
    pub duration_ms: i64,
    pub slow_mo: bool,
    pub r2_key: Option<String>,
    pub created_at_ms: i64,
}

/// Durable replay handoff. A tag is written here before OBS is asked to save;
/// Pro (or the free local path) claims pending rows and reports completion.
/// A crash between OBS SaveReplayBuffer and completion leaves a recoverable row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayOutboxRecord {
    pub id: String,
    pub match_id: String,
    pub event_id: Option<String>,
    pub event_type: String,
    pub player: String,
    pub duration_ms: i64,
    /// Real file path returned by OBS after SaveReplayBuffer completed.
    pub saved_path: Option<String>,
    pub payload_json: String,
    /// `pending`, `processing`, `saved`, `processed`, or `failed`.
    pub status: String,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Lifecycle state for a durable replay handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayOutboxStatus {
    Pending,
    Processing,
    Saved,
    Processed,
    Failed,
}

impl ReplayOutboxStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Processing => "processing",
            Self::Saved => "saved",
            Self::Processed => "processed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "processing" => Some(Self::Processing),
            "saved" => Some(Self::Saved),
            "processed" => Some(Self::Processed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Storage contract used by the public outbox writer and Pro's consumer.
///
/// Implementations must make `claim` atomic so two workers cannot process the
/// same replay. Re-claiming a `failed` row is the retry path; `complete` and
/// `fail` are idempotent.
pub trait ReplayOutboxStore: Send {
    fn enqueue_replay_outbox(&self, record: &ReplayOutboxRecord) -> Result<(), DbError>;
    fn get_replay_outbox(&self, id: &str) -> Result<Option<ReplayOutboxRecord>, DbError>;
    fn list_pending_replay_outbox(&self) -> Result<Vec<ReplayOutboxRecord>, DbError>;
    fn claim_replay_outbox(&self, id: &str, now_ms: i64) -> Result<bool, DbError>;
    fn mark_replay_outbox_saved(
        &self,
        id: &str,
        saved_path: &str,
        now_ms: i64,
    ) -> Result<bool, DbError>;
    fn complete_replay_outbox(&self, id: &str, now_ms: i64) -> Result<bool, DbError>;
    fn fail_replay_outbox(
        &self,
        id: &str,
        error: &str,
        now_ms: i64,
    ) -> Result<bool, DbError>;
}

/// Soundboard pad definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundboardPadRecord {
    pub id: String,
    pub label: String,
    pub file_path: String,
    pub gain: f32,
    pub hotkey: Option<String>,
    pub sort_order: i32,
}

/// Persistent license token record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LicenseTokenRecord {
    pub token: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Portable `.hcast`-style profile content (teams, rosters, pads).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileSnapshot {
    pub version: u32,
    pub exported_at_ms: i64,
    pub teams: Vec<TeamIdentity>,
    pub roster_locks: Vec<RosterLockManifest>,
    pub soundboard_pads: Vec<SoundboardPadRecord>,
}

/// SQLite repository handle.
pub struct CastDb {
    conn: Connection,
}

impl CastDb {
    /// Open or create a database file and run migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// Open an in-memory database (tests, ephemeral rigs).
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// Apply the schema. Safe to call repeatedly.
    pub fn migrate(&self) -> Result<(), DbError> {
        self.conn.execute_batch(SCHEMA_SQL)?;
        Ok(())
    }

    // ---------- Leagues & seasons ----------

    pub fn upsert_league(&self, id: &str, name: &str, now_ms: i64) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO leagues (id, name, created_at_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name",
            params![id, name, now_ms],
        )?;
        Ok(())
    }

    pub fn list_leagues(&self) -> Result<Vec<(String, String)>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name FROM leagues ORDER BY name COLLATE NOCASE")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_season(
        &self,
        id: &str,
        league_id: &str,
        name: &str,
        now_ms: i64,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO seasons (id, league_id, name, created_at_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET league_id = excluded.league_id, name = excluded.name",
            params![id, league_id, name, now_ms],
        )?;
        Ok(())
    }

    // ---------- Teams ----------

    pub fn upsert_team(&self, team: &TeamIdentity, now_ms: i64) -> Result<(), DbError> {
        team.validate()
            .map_err(|e| DbError::Invalid(e.to_string()))?;
        self.conn.execute(
            "INSERT INTO teams (id, name, tag, primary_color, secondary_color, logo_url, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                tag = excluded.tag,
                primary_color = excluded.primary_color,
                secondary_color = excluded.secondary_color,
                logo_url = excluded.logo_url",
            params![
                team.id,
                team.name,
                team.normalized_tag(),
                team.primary_color,
                team.secondary_color,
                team.logo_url,
                now_ms
            ],
        )?;
        Ok(())
    }

    pub fn get_team(&self, id: &str) -> Result<Option<TeamIdentity>, DbError> {
        let team = self
            .conn
            .query_row(
                "SELECT id, name, tag, primary_color, secondary_color, logo_url FROM teams WHERE id = ?1",
                params![id],
                |row| {
                    Ok(TeamIdentity {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        tag: row.get(2)?,
                        primary_color: row.get(3)?,
                        secondary_color: row.get(4)?,
                        logo_url: row.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(team)
    }

    pub fn list_teams(&self) -> Result<Vec<TeamIdentity>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, tag, primary_color, secondary_color, logo_url FROM teams ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(TeamIdentity {
                id: row.get(0)?,
                name: row.get(1)?,
                tag: row.get(2)?,
                primary_color: row.get(3)?,
                secondary_color: row.get(4)?,
                logo_url: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ---------- Roster locks ----------

    pub fn save_roster_lock(&self, manifest: &RosterLockManifest) -> Result<(), DbError> {
        manifest
            .validate()
            .map_err(|e| DbError::Invalid(e.to_string()))?;
        let json = serde_json::to_string(manifest)?;
        self.conn.execute(
            "INSERT INTO roster_locks (match_id, league_id, season_id, manifest_json, locked_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(match_id) DO UPDATE SET
                league_id = excluded.league_id,
                season_id = excluded.season_id,
                manifest_json = excluded.manifest_json,
                locked_at_ms = excluded.locked_at_ms",
            params![
                manifest.match_id,
                manifest.league_id,
                manifest.season_id,
                json,
                manifest.locked_at_ms
            ],
        )?;
        Ok(())
    }

    pub fn get_roster_lock(&self, match_id: &str) -> Result<Option<RosterLockManifest>, DbError> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT manifest_json FROM roster_locks WHERE match_id = ?1",
                params![match_id],
                |row| row.get(0),
            )
            .optional()?;
        match json {
            Some(j) => Ok(Some(serde_json::from_str(&j)?)),
            None => Ok(None),
        }
    }

    pub fn list_roster_locks(&self) -> Result<Vec<RosterLockManifest>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT manifest_json FROM roster_locks ORDER BY locked_at_ms DESC")?;
        let rows = stmt.query_map(params![match_id], |row| row.get(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    // ---------- Matches ----------

    pub fn save_match(&self, state: &MatchState) -> Result<(), DbError> {
        let game_json = serde_json::to_string(&state.game)?;
        let state_json = serde_json::to_string(state)?;
        let ended_at = if state.clock.phase == ClockPhase::PostMatch {
            Some(state.updated_at_ms)
        } else {
            None
        };
        self.conn.execute(
            "INSERT INTO matches (id, game_json, best_of, state_json, started_at_ms, ended_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                game_json = excluded.game_json,
                best_of = excluded.best_of,
                state_json = excluded.state_json,
                ended_at_ms = excluded.ended_at_ms",
            params![
                state.match_id,
                game_json,
                state.best_of as i64,
                state_json,
                state.updated_at_ms,
                ended_at
            ],
        )?;
        Ok(())
    }

    pub fn load_match(&self, match_id: &str) -> Result<Option<MatchState>, DbError> {