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
    season_id TEXT NOT NULL,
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
            "INSERT INTO seasons (id, league_id, name, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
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
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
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
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT state_json FROM matches WHERE id = ?1",
                params![match_id],
                |row| row.get(0),
            )
            .optional()?;
        match json {
            Some(j) => Ok(Some(serde_json::from_str(&j)?)),
            None => Ok(None),
        }
    }

    pub fn list_matches(&self) -> Result<Vec<MatchState>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT state_json FROM matches ORDER BY started_at_ms DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn delete_match(&self, match_id: &str) -> Result<bool, DbError> {
        let changed = self
            .conn
            .execute("DELETE FROM matches WHERE id = ?1", params![match_id])?;
        Ok(changed > 0)
    }

    // ---------- Events ----------

    pub fn append_event(&self, event: &BroadcastEvent) -> Result<(), DbError> {
        let side = event.side.map(side_str);
        let payload_json = serde_json::to_string(&event.payload)?;
        self.conn.execute(
            "INSERT INTO match_events (id, match_id, ts_ms, kind, side, player, description, replay_tag, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                ts_ms = excluded.ts_ms,
                kind = excluded.kind,
                side = excluded.side,
                player = excluded.player,
                description = excluded.description,
                replay_tag = excluded.replay_tag,
                payload_json = excluded.payload_json",
            params![
                event.id,
                event.match_id,
                event.ts_ms,
                kind_str(event.kind),
                side,
                event.player,
                event.description,
                event.replay_tag as i64,
                payload_json
            ],
        )?;
        Ok(())
    }

    pub fn list_events(&self, match_id: &str) -> Result<Vec<BroadcastEvent>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, match_id, ts_ms, kind, side, player, description, replay_tag, payload_json
             FROM match_events WHERE match_id = ?1 ORDER BY ts_ms ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![match_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, match_id, ts_ms, kind, side, player, description, replay_tag, payload_json) =
                row?;
            out.push(BroadcastEvent {
                id,
                match_id,
                ts_ms,
                kind: kind_from_str(&kind),
                side: side_from_str(side.as_deref()),
                player,
                description,
                replay_tag: replay_tag != 0,
                payload: serde_json::from_str(&payload_json)?,
            });
        }
        Ok(out)
    }

    // ---------- VDO rooms ----------

    pub fn save_vdo_room(&self, room: &VdoRoomRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO vdo_rooms (room_id, password, director_url, config_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(room_id) DO UPDATE SET
                password = excluded.password,
                director_url = excluded.director_url,
                config_json = excluded.config_json,
                created_at_ms = excluded.created_at_ms",
            params![
                room.room_id,
                room.password,
                room.director_url,
                room.config_json,
                room.created_at_ms
            ],
        )?;
        Ok(())
    }

    pub fn get_vdo_room(&self, room_id: &str) -> Result<Option<VdoRoomRecord>, DbError> {
        let record = self
            .conn
            .query_row(
                "SELECT room_id, password, director_url, config_json, created_at_ms FROM vdo_rooms WHERE room_id = ?1",
                params![room_id],
                |row| {
                    Ok(VdoRoomRecord {
                        room_id: row.get(0)?,
                        password: row.get(1)?,
                        director_url: row.get(2)?,
                        config_json: row.get(3)?,
                        created_at_ms: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(record)
    }

    // ---------- Replay outbox ----------

    fn replay_outbox_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReplayOutboxRecord> {
        Ok(ReplayOutboxRecord {
            id: row.get(0)?,
            match_id: row.get(1)?,
            event_id: row.get(2)?,
            event_type: row.get(3)?,
            player: row.get(4)?,
            duration_ms: row.get(5)?,
            saved_path: row.get(6)?,
            payload_json: row.get(7)?,
            status: row.get(8)?,
            attempts: row.get::<_, i64>(9)?.max(0) as u32,
            last_error: row.get(10)?,
            created_at_ms: row.get(11)?,
            updated_at_ms: row.get(12)?,
        })
    }

    /// Insert a replay handoff before any OBS side effect is attempted.
    pub fn enqueue_replay_outbox(&self, record: &ReplayOutboxRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO replay_outbox
             (id, match_id, event_id, event_type, player, duration_ms, saved_path,
              payload_json, status, attempts, last_error, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO NOTHING",
            params![
                record.id,
                record.match_id,
                record.event_id,
                record.event_type,
                record.player,
                record.duration_ms,
                record.saved_path,
                record.payload_json,
                record.status,
                record.attempts as i64,
                record.last_error,
                record.created_at_ms,
                record.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn get_replay_outbox(&self, id: &str) -> Result<Option<ReplayOutboxRecord>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, match_id, event_id, event_type, player, duration_ms, saved_path,
                        payload_json, status, attempts, last_error, created_at_ms, updated_at_ms
                 FROM replay_outbox WHERE id = ?1",
                params![id],
                Self::replay_outbox_from_row,
            )
            .optional()?)
    }

    /// Recover every replay that has not reached a terminal state. `processing`
    /// is included because a process can die while Pro owns the row.
    pub fn list_pending_replay_outbox(&self) -> Result<Vec<ReplayOutboxRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, match_id, event_id, event_type, player, duration_ms, saved_path,
                    payload_json, status, attempts, last_error, created_at_ms, updated_at_ms
             FROM replay_outbox
             WHERE status IN ('pending', 'processing', 'saved', 'failed')
             ORDER BY created_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map([], Self::replay_outbox_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Claim one saved replay for Pro processing. Returns false when another
    /// worker already claimed it. `processing` rows are recoverable only after
    /// the stale-claim window, so two live workers cannot both render a clip.
    pub fn claim_replay_outbox(&self, id: &str, now_ms: i64) -> Result<bool, DbError> {
        // Pro may only consume media that OBS actually saved. A saved clip
        // stays retryable after a render/upload failure; processed is terminal.
        let stale_before = now_ms.saturating_sub(120_000);
        let changed = self.conn.execute(
            "UPDATE replay_outbox
             SET status = 'processing', attempts = attempts + 1, updated_at_ms = ?2
             WHERE id = ?1
               AND saved_path IS NOT NULL
               AND (
                 status IN ('saved', 'failed')
                 OR (status = 'processing' AND updated_at_ms <= ?3)
               )",
            params![id, now_ms, stale_before],
        )?;
        Ok(changed == 1)
    }

    /// Attach OBS's real saved path and make the row eligible for rendering.
    /// Completed rows are terminal and must never be reopened.
    pub fn mark_replay_outbox_saved(
        &self,
        id: &str,
        saved_path: &str,
        now_ms: i64,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE replay_outbox
             SET status = 'saved', saved_path = ?2, last_error = NULL, updated_at_ms = ?3
             WHERE id = ?1 AND status IN ('pending', 'saved', 'failed')",
            params![id, saved_path, now_ms],
        )?;
        Ok(changed == 1)
    }

    pub fn complete_replay_outbox(&self, id: &str, now_ms: i64) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE replay_outbox
             SET status = 'processed', last_error = NULL, updated_at_ms = ?2
             WHERE id = ?1 AND status IN ('saved', 'processing', 'failed')",
            params![id, now_ms],
        )?;
        Ok(changed == 1)
    }

    pub fn fail_replay_outbox(
        &self,
        id: &str,
        error: &str,
        now_ms: i64,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE replay_outbox
             SET status = 'failed', last_error = ?2, updated_at_ms = ?3
             WHERE id = ?1 AND status IN ('pending', 'saved', 'processing', 'failed')",
            params![id, error, now_ms],
        )?;
        Ok(changed == 1)
    }

    // ---------- Replay clips ----------

    pub fn save_replay_clip(&self, clip: &ReplayClipRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO replay_clips (id, match_id, event_id, file_path, duration_ms, slow_mo, r2_key, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                file_path = excluded.file_path,
                duration_ms = excluded.duration_ms,
                slow_mo = excluded.slow_mo,
                r2_key = excluded.r2_key",
            params![
                clip.id,
                clip.match_id,
                clip.event_id,
                clip.file_path,
                clip.duration_ms,
                clip.slow_mo as i64,
                clip.r2_key,
                clip.created_at_ms
            ],
        )?;
        Ok(())
    }

    pub fn list_replay_clips(&self, match_id: &str) -> Result<Vec<ReplayClipRecord>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, match_id, event_id, file_path, duration_ms, slow_mo, r2_key, created_at_ms
             FROM replay_clips WHERE match_id = ?1 ORDER BY created_at_ms DESC")?;
        let rows = stmt.query_map(params![match_id], |row| {
            Ok(ReplayClipRecord {
                id: row.get(0)?,
                match_id: row.get(1)?,
                event_id: row.get(2)?,
                file_path: row.get(3)?,
                duration_ms: row.get(4)?,
                slow_mo: row.get::<_, i64>(5)? != 0,
                r2_key: row.get(6)?,
                created_at_ms: row.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ---------- Soundboard pads ----------

    pub fn upsert_soundboard_pad(&self, pad: &SoundboardPadRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO soundboard_pads (id, label, file_path, gain, hotkey, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                label = excluded.label,
                file_path = excluded.file_path,
                gain = excluded.gain,
                hotkey = excluded.hotkey,
                sort_order = excluded.sort_order",
            params![
                pad.id,
                pad.label,
                pad.file_path,
                pad.gain as f64,
                pad.hotkey,
                pad.sort_order as i64
            ],
        )?;
        Ok(())
    }

    pub fn list_soundboard_pads(&self) -> Result<Vec<SoundboardPadRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, file_path, gain, hotkey, sort_order
             FROM soundboard_pads ORDER BY sort_order ASC, label ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SoundboardPadRecord {
                id: row.get(0)?,
                label: row.get(1)?,
                file_path: row.get(2)?,
                gain: row.get::<_, f64>(3)? as f32,
                hotkey: row.get(4)?,
                sort_order: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ---------- License token ----------

    /// Get the persisted license token, if any.
    pub fn get_license_token(&self) -> Result<Option<String>, DbError> {
        let token: Option<String> = self
            .conn
            .query_row(
                "SELECT token FROM license_token WHERE id = 1",
                params![],
                |row| row.get(0),
            )
            .optional()?;
        Ok(token)
    }

    /// Set or update the persisted license token.
    /// Only persists tokens after successful verification.
    pub fn set_license_token(&self, token: &str, now_ms: i64) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO license_token (id, token, created_at_ms, updated_at_ms)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                token = excluded.token,
                updated_at_ms = excluded.updated_at_ms",
            params![token, now_ms, now_ms],
        )?;
        Ok(())
    }

    /// Clear the persisted license token.
    pub fn clear_license_token(&self, now_ms: i64) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE license_token SET token = NULL, updated_at_ms = ?1 WHERE id = 1",
            params![now_ms],
        )?;
        Ok(())
    }

    // ---------- Profile export / import ----------

    /// Export the portable profile content used in `.hcast` bundles.
    pub fn export_profile(&self, now_ms: i64) -> Result<ProfileSnapshot, DbError> {
        Ok(ProfileSnapshot {
            version: 1,
            exported_at_ms: now_ms,
            teams: self.list_teams()?,
            roster_locks: self.list_roster_locks()?,
            soundboard_pads: self.list_soundboard_pads()?,
        })
    }

    /// Import a profile snapshot, upserting every record.
    pub fn import_profile(&self, snapshot: &ProfileSnapshot) -> Result<(), DbError> {
        for team in &snapshot.teams {
            self.upsert_team(team, snapshot.exported_at_ms)?;
        }
        for lock in &snapshot.roster_locks {
            self.save_roster_lock(lock, snapshot.exported_at_ms)?;
        }
        for pad in &snapshot.soundboard_pads {
            self.upsert_soundboard_pad(pad)?;
        }
        Ok(())
    }
}

impl ReplayOutboxStore for CastDb {
    fn enqueue_replay_outbox(&self, record: &ReplayOutboxRecord) -> Result<(), DbError> {
        CastDb::enqueue_replay_outbox(self, record)
    }

    fn get_replay_outbox(&self, id: &str) -> Result<Option<ReplayOutboxRecord>, DbError> {
        CastDb::get_replay_outbox(self, id)
    }

    fn list_pending_replay_outbox(&self) -> Result<Vec<ReplayOutboxRecord>, DbError> {
        CastDb::list_pending_replay_outbox(self)
    }

    fn claim_replay_outbox(&self, id: &str, now_ms: i64) -> Result<bool, DbError> {
        CastDb::claim_replay_outbox(self, id, now_ms)
    }

    fn mark_replay_outbox_saved(
        &self,
        id: &str,
        saved_path: &str,
        now_ms: i64,
    ) -> Result<bool, DbError> {
        CastDb::mark_replay_outbox_saved(self, id, saved_path, now_ms)
    }

    fn complete_replay_outbox(&self, id: &str, now_ms: i64) -> Result<bool, DbError> {
        CastDb::complete_replay_outbox(self, id, now_ms)
    }

    fn fail_replay_outbox(
        &self,
        id: &str,
        error: &str,
        now_ms: i64,
    ) -> Result<bool, DbError> {
        CastDb::fail_replay_outbox(self, id, error, now_ms)
    }
}

fn side_str(side: Side) -> &'static str {
    match side {
        Side::Blue => "blue",
        Side::Orange => "orange",
    }
}

fn side_from_str(value: Option<&str>) -> Option<Side> {
    match value {
        Some("blue") => Some(Side::Blue),
        Some("orange") => Some(Side::Orange),
        _ => None,
    }
}

fn kind_str(kind: BroadcastEventKind) -> &'static str {
    match kind {
        BroadcastEventKind::MatchStart => "match_start",
        BroadcastEventKind::Kickoff => "kickoff",
        BroadcastEventKind::Goal => "goal",
        BroadcastEventKind::Save => "save",
        BroadcastEventKind::Assist => "assist",
        BroadcastEventKind::Shot => "shot",
        BroadcastEventKind::Demo => "demo",
        BroadcastEventKind::Clutch => "clutch",
        BroadcastEventKind::RoundEnd => "round_end",
        BroadcastEventKind::OvertimeStart => "overtime_start",
        BroadcastEventKind::OvertimeGoal => "overtime_goal",
        BroadcastEventKind::MatchEnd => "match_end",
        BroadcastEventKind::Intermission => "intermission",
        BroadcastEventKind::ReplayTagged => "replay_tagged",
        BroadcastEventKind::LowerThird => "lower_third",
        BroadcastEventKind::Custom => "custom",
    }
}

fn kind_from_str(value: &str) -> BroadcastEventKind {
    match value {
        "match_start" => Some(BroadcastEventKind::MatchStart),
        "kickoff" => Some(BroadcastEventKind::Kickoff),
        "goal" => Some(BroadcastEventKind::Goal),
        "save" => Some(BroadcastEventKind::Save),
        "assist" => Some(BroadcastEventKind::Assist),
        "shot" => Some(BroadcastEventKind::Shot),
        "demo" => Some(BroadcastEventKind::Demo),
        "clutch" => Some(BroadcastEventKind::Clutch),
        "round_end" => Some(BroadcastEventKind::RoundEnd),
        "overtime_start" => Some(BroadcastEventKind::OvertimeStart),
        "overtime_goal" => Some(BroadcastEventKind::OvertimeGoal),
        "match_end" => Some(BroadcastEventKind::MatchEnd),
        "intermission" => Some(BroadcastEventKind::Intermission),
        "replay_tagged" => Some(BroadcastEventKind::ReplayTagged),
        "lower_third" => Some(BroadcastEventKind::LowerThird),
        _ => None,
    }
    .unwrap_or(BroadcastEventKind::Custom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ClockStateMachine;
    use crate::types::{GameKind, RosterLockManifest};
    use serde_json::json;

    fn sample_team(id: &str, name: &str, tag: &str) -> TeamIdentity {
        TeamIdentity::new(id, name, tag, "#38BDF8", "#0C0C0F")
    }

    #[test]
    fn team_round_trip_and_validation() {
        let db = CastDb::open_in_memory().unwrap();
        let team = sample_team("t1", "Obsidian", "obs").with_logo("https://cdn.example/obs.png");
        db.upsert_team(&team, 1_000).unwrap();
        let loaded = db.get_team("t1").unwrap().unwrap();
        assert_eq!(loaded.tag, "OBS", "tags are normalized to uppercase");
        assert_eq!(loaded.logo_url.as_deref(), Some("https://cdn.example/obs.png"));
        assert_eq!(db.list_teams().unwrap().len(), 1);

        let bad = TeamIdentity::new("t2", "Bad", "B!", "#38BDF8", "#0C0C0F");
        assert!(matches!(db.upsert_team(&bad, 1_000), Err(DbError::Invalid(_))));
        assert!(db.get_team("missing").unwrap().is_none());
    }

    #[test]
    fn roster_lock_round_trip() {
        let db = CastDb::open_in_memory().unwrap();
        let manifest = RosterLockManifest::new(
            "league-1",
            "season-1",
            "match-1",
            sample_team("t1", "Obsidian", "obs"),
            sample_team("t2", "Apex Nova", "APX"),
            5,
            2_000,
        );
        db.save_roster_lock(&manifest).unwrap();
        let loaded = db.get_roster_lock("match-1").unwrap().unwrap();
        assert_eq!(loaded, manifest);
        assert_eq!(db.list_roster_locks().unwrap().len(), 1);
        assert!(db.get_roster_lock("nope").unwrap().is_none());
    }

    #[test]
    fn match_round_trip_preserves_clock_and_roster() {
        let db = CastDb::open_in_memory().unwrap();
        let mut state = MatchState::new(
            "match-1",
            GameKind::RocketLeague,
            "srt://observer-01",
            sample_team("t1", "Obsidian", "obs"),
            sample_team("t2", "Apex Nova", "APX"),
            5,
            300,
            0,
        );
        let manifest = RosterLockManifest::new(
            "league-1",
            "season-1",
            "match-1",
            sample_team("t1", "Obsidian", "obs"),
            sample_team("t2", "Apex Nova", "APX"),
            5,
            0,
        );
        manifest.apply_to(&mut state).unwrap();
        state.clock = ClockStateMachine::new(300, 0).into_state();
        state.clock.phase = ClockPhase::Regulation;
        state.clock.remaining_ms = 24_000;
        state.blue_score = 2;
        state.orange_score = 2;
        state.recompute_heat();
        db.save_match(&state).unwrap();

        let loaded = db.load_match("match-1").unwrap().unwrap();
        assert_eq!(loaded, state);
        assert_eq!(loaded.clock.remaining_ms, 24_000);
        assert_eq!(loaded.heat.score, 70);
        assert!(loaded.roster_locked);
        assert_eq!(db.list_matches().unwrap().len(), 1);
        assert!(db.delete_match("match-1").unwrap());
        assert!(db.load_match("match-1").unwrap().is_none());
    }

    #[test]
    fn event_history_round_trip_in_order() {
        let db = CastDb::open_in_memory().unwrap();
        let e1 = BroadcastEvent::new("m1", BroadcastEventKind::Kickoff, 100);
        let e2 = BroadcastEvent::new("m1", BroadcastEventKind::Goal, 200)
            .with_side(Side::Blue)
            .with_player("Vex")
            .with_description("Opener")
            .with_payload(json!({ "speed_kph": 128 }));
        let e3 = BroadcastEvent::new("m2", BroadcastEventKind::Save, 150);
        db.append_event(&e2).unwrap();
        db.append_event(&e1).unwrap();
        db.append_event(&e3).unwrap();

        let events = db.list_events("m1").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].id, e1.id);
        assert_eq!(events[1].id, e2.id);
        assert_eq!(events[1].side.as_deref(), Some("blue"));
        assert_eq!(events[1].player.as_deref(), Some("Vex"));
        assert_eq!(events[1].payload["speed_kph"], 128);
        assert!(events[1].replay_tag);
        assert_eq!(db.list_events("m2").unwrap().len(), 1);
    }

    #[test]
    fn vdo_rooms_clips_and_pads_round_trip() {
        let db = CastDb::open_in_memory().unwrap();

        let room = VdoRoomRecord {
            room_id: "habiff-cast-abc".into(),
            password: "482913".into(),
            director_url: "https://vdo.ninja/?director=habiff-cast-abc&p=482913".into(),
            config_json: "{\"roles\":[\"caster1\",\"caster2\"]}".into(),
            created_at_ms: 10,
        };
        db.save_vdo_room(&room).unwrap();
        assert_eq!(db.get_vdo_room("habiff-cast-abc").unwrap().unwrap(), room);
        assert!(db.get_vdo_room("missing").unwrap().is_none());

        let clip = ReplayClipRecord {
            id: "clip-1".into(),
            match_id: "m1".into(),
            event_id: Some("evt-1".into()),
            file_path: "C:/clips/clip-1.mp4".into(),
            duration_ms: 14_000,
            slow_mo: true,
            r2_key: Some("clips/m1/clip-1.mp4".into()),
            created_at_ms: 20,
        };
        db.save_replay_clip(&clip).unwrap();
        assert_eq!(db.list_replay_clips("m1").unwrap(), vec![clip]);

        let pad = SoundboardPadRecord {
            id: "pad-horn".into(),
            label: "Horn".into(),
            file_path: "sfx/goal-horn.wav".into(),
            gain: 0.9,
            hotkey: Some("F1".into()),
            sort_order: 1,
        };
        db.upsert_soundboard_pad(&pad).unwrap();
        let pads = db.list_soundboard_pads().unwrap();
        assert_eq!(pads.len(), 1);
        assert_eq!(pads[0].label, "Goal Horn");
        assert!((pads[0].gain - 0.9).abs() < 1e-5);
    }

    #[test]
    fn replay_outbox_recovers_and_claims_saved_work_once() {
        let db = CastDb::open_in_memory().unwrap();
        let record = ReplayOutboxRecord {
            id: "clip-1".into(),
            match_id: "m1".into(),
            event_id: Some("evt-1".into()),
            event_type: "replay_tagged".into(),
            player: String::new(),
            duration_ms: 14_000,
            saved_path: None,
            payload_json: "{\"slow_mo\":0.6}".into(),
            status: ReplayOutboxStatus::Pending.as_str().into(),
            attempts: 0,
            last_error: None,
            created_at_ms: 10,
            updated_at_ms: 10,
        };
        db.enqueue_replay_outbox(&record).unwrap();
        assert_eq!(db.list_pending_replay_outbox().unwrap(), vec![record.clone()]);
        assert!(!db.claim_replay_outbox("clip-1", 11).unwrap(), "pending has no OBS media");
        assert!(db.mark_replay_outbox_saved("clip-1", "C:/replays/clip-1.mp4", 12).unwrap());
        let saved = db.get_replay_outbox("clip-1").unwrap().unwrap();
        assert_eq!(saved.status, ReplayOutboxStatus::Saved.as_str());
        assert_eq!(saved.saved_path.as_deref(), Some("C:/replays/clip-1.mp4"));
        assert!(db.claim_replay_outbox("clip-1", 13).unwrap());
        assert!(!db.claim_replay_outbox("clip-1", 14).unwrap(), "claim is atomic");
        assert_eq!(
            db.get_replay_outbox("clip-1").unwrap().unwrap().attempts,
            1
        );
        assert!(db.fail_replay_outbox("clip-1", "ffmpeg exited 1", 15).unwrap());
        assert_eq!(db.list_pending_replay_outbox().unwrap().len(), 1);
        assert!(db.claim_replay_outbox("clip-1", 16).unwrap(), "failed work retries");
        assert!(db.complete_replay_outbox("clip-1", 17).unwrap());
        assert!(db.list_pending_replay_outbox().unwrap().is_empty());
        assert_eq!(
            db.get_replay_outbox("clip-1").unwrap().unwrap().status,
            ReplayOutboxStatus::Processed.as_str()
        );
    }

    #[test]
    fn profile_export_import_round_trip() {
        let source = CastDb::open_in_memory().unwrap();
        source.upsert_team(&sample_team("t1", "Obsidian", "obs"), 1).unwrap();
        source.upsert_soundboard_pad(&SoundboardPadRecord {
            id: "pad-1".into(),
            label: "Horn".into(),
            file_path: "horn.wav".into(),
            gain: 1.0,
            hotkey: None,
            sort_order: 1,
        }).unwrap();
        let snapshot = source.export_profile(999).unwrap();
        assert_eq!(snapshot.version, 1);
        assert_eq!(snapshot.exported_at_ms, 999);
        assert_eq!(snapshot.teams.len(), 1);
        assert_eq!(snapshot.soundboard_pads.len(), 1);

        let target = CastDb::open_in_memory().unwrap();
        target.import_profile(&snapshot).unwrap();
        assert_eq!(target.list_teams().unwrap().len(), 1);
        assert_eq!(target.list_soundboard_pads().unwrap().len(), 1);
        assert_eq!(target.export_profile(1_000).unwrap().teams, snapshot.teams);
    }
}
