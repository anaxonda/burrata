use burrata_core::matching::normalize_title_ignoring_intraword_apostrophes as radio_title_key;
use burrata_core::models::Track;
use burrata_core::worker::Worker;
use burrata_providers::radio::{RadioStation, RadioTrackMetadata};
use burrata_store::storage::{HistoryLookup, PlayStat, PlayStatsSource, Store};
use chrono::{DateTime, Days, NaiveDate, SecondsFormat, Utc};
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension, Transaction,
    TransactionBehavior,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, MutexGuard};
use std::{collections::HashMap, path::Path};

const INCLUDE_RADIO_SONGS_KEY: &str = "includeRadioSongsInPlaybackHistory.v1";

/// Existing profiles without an explicit preference default to enabled.
pub fn include_radio_songs_in_history(store: &Store) -> Result<bool, String> {
    Ok(store
        .get_json_preference(INCLUDE_RADIO_SONGS_KEY)?
        .and_then(|value| value.as_bool().map(|enabled| enabled.to_owned()))
        .unwrap_or(true))
}

pub fn set_include_radio_songs_in_history(store: &Store, enabled: bool) -> Result<(), String> {
    store.set_json_preference(INCLUDE_RADIO_SONGS_KEY, &Value::Bool(enabled))
}

pub use burrata_providers::radio::radio_song_track;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackHistoryEntry {
    pub session_id: String,
    pub played_at: String,
    pub provider: String,
    pub track: Track,
    pub chapter: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TrackPlaylistMembership {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TrackLibrarySummary {
    pub track_id: String,
    pub play_count: usize,
    /// Up to 100 recent recorded successful playback timestamps, newest first.
    pub played_at: Vec<String>,
    /// Stable occurrence identity paired with each timestamp for exact history navigation.
    pub played_occurrences: Vec<TrackPlaybackOccurrence>,
    /// True when additional older timestamps exist beyond `playedAt`.
    pub played_at_has_more: bool,
    /// Active named playlist memberships; system Downloads is reported separately.
    pub playlists: Vec<TrackPlaylistMembership>,
    pub in_library: bool,
    /// True only when an attached local audio asset currently exists on disk.
    pub downloaded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TrackPlaybackOccurrence {
    pub session_id: String,
    pub played_at: String,
}

fn default_search_limit() -> u32 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackHistorySearchOptions {
    #[serde(default)]
    pub availability: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub station_id: Option<String>,
    /// RFC3339 instant or YYYY-MM-DD (inclusive start of day).
    #[serde(default)]
    pub from: Option<String>,
    /// RFC3339 instant or YYYY-MM-DD (inclusive end of day).
    #[serde(default)]
    pub to: Option<String>,
    /// `oldest` sorts oldest-first. Any other value sorts newest-first.
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub sort_field: Option<String>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub min_duration_seconds: Option<f64>,
    #[serde(default)]
    pub max_duration_seconds: Option<f64>,
    #[serde(default = "default_search_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackHistoryPage {
    pub items: Vec<PlaybackHistoryEntry>,
    pub total: usize,
    pub has_more: bool,
}

/// One summary row per played track id, so sorting by "Last played" or "My plays" never reads
/// the history itself. A play is one history row (one successful start), as everywhere else.
/// Triggers keep it exact for every writer: recording, device sync, restore, delete and clear.
///
/// An older history is added to it in batches after launch. `..._state` holds how far that got:
/// plays up to `done` (by session id, which survives VACUUM) are counted, and the triggers leave
/// the rest to the batches. Until `complete`, sorting reads the history itself. A missing state
/// row (new install, or a backup copy that emptied the summary) starts the summary over.
const TRACK_STATS_TRIGGERS: i64 = 3;

const TRACK_STATS_SQL: &str = "
CREATE TABLE IF NOT EXISTS playback_track_stats (
  track_id TEXT PRIMARY KEY NOT NULL,
  plays INTEGER NOT NULL,
  last_played REAL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS playback_track_stats_state (
  id INTEGER PRIMARY KEY CHECK(id=1),
  done TEXT,
  complete INTEGER NOT NULL
);
DROP TRIGGER IF EXISTS playback_track_stats_insert;
DROP TRIGGER IF EXISTS playback_track_stats_delete;
DROP TRIGGER IF EXISTS playback_track_stats_update;
CREATE TRIGGER playback_track_stats_insert AFTER INSERT ON playback_history
WHEN json_extract(NEW.track_json,'$.id') IS NOT NULL
  AND EXISTS(SELECT 1 FROM playback_track_stats_state WHERE complete=1 OR NEW.session_id<=done)
BEGIN
  INSERT INTO playback_track_stats(track_id,plays,last_played)
    SELECT json_extract(NEW.track_json,'$.id'),0,NULL
    WHERE NOT EXISTS(SELECT 1 FROM playback_track_stats WHERE track_id=json_extract(NEW.track_json,'$.id'));
  UPDATE playback_track_stats SET plays=plays+1,
    last_played=max(coalesce(last_played,julianday(NEW.played_at)),coalesce(julianday(NEW.played_at),last_played))
    WHERE track_id=json_extract(NEW.track_json,'$.id');
END;
CREATE TRIGGER playback_track_stats_delete AFTER DELETE ON playback_history
WHEN json_extract(OLD.track_json,'$.id') IS NOT NULL
  AND EXISTS(SELECT 1 FROM playback_track_stats_state WHERE complete=1 OR OLD.session_id<=done)
BEGIN
  UPDATE playback_track_stats SET plays=plays-1,
    last_played=CASE WHEN julianday(OLD.played_at)>=last_played
      THEN (SELECT max(julianday(played_at)) FROM playback_history
            WHERE json_extract(track_json,'$.id')=json_extract(OLD.track_json,'$.id')
              AND EXISTS(SELECT 1 FROM playback_track_stats_state s
                         WHERE s.complete=1 OR playback_history.session_id<=s.done))
      ELSE last_played END
    WHERE track_id=json_extract(OLD.track_json,'$.id');
  DELETE FROM playback_track_stats WHERE track_id=json_extract(OLD.track_json,'$.id') AND plays<=0;
END;
CREATE TRIGGER playback_track_stats_update AFTER UPDATE OF track_json,played_at ON playback_history
WHEN json_extract(OLD.track_json,'$.id') IS NOT json_extract(NEW.track_json,'$.id') OR OLD.played_at IS NOT NEW.played_at
BEGIN
  DELETE FROM playback_track_stats WHERE track_id IN (json_extract(OLD.track_json,'$.id'),json_extract(NEW.track_json,'$.id'));
  INSERT INTO playback_track_stats(track_id,plays,last_played)
    SELECT json_extract(track_json,'$.id'),count(*),max(julianday(played_at)) FROM playback_history
    WHERE json_extract(track_json,'$.id') IN (json_extract(OLD.track_json,'$.id'),json_extract(NEW.track_json,'$.id'))
      AND EXISTS(SELECT 1 FROM playback_track_stats_state s
                 WHERE s.complete=1 OR playback_history.session_id<=s.done)
    GROUP BY 1;
END;
DELETE FROM playback_track_stats;
INSERT OR REPLACE INTO playback_track_stats_state(id,done,complete) VALUES(1,NULL,0);
";

/// Plays added to the summary per batch; each batch is one short transaction.
const TRACK_STATS_BATCH: usize = 2_000;

/// The same summary read from the history itself, while the stored one is incomplete.
const TRACK_STATS_FROM_HISTORY: &str = "SELECT json_extract(track_json,'$.id'),count(*),max(julianday(played_at)) FROM playback_history WHERE json_extract(track_json,'$.id') IS NOT NULL GROUP BY 1";

/// Installs the summary for a new profile, a history from an older build or a restored copy
/// without it. An up-to-date database is only checked. Only one batch is summarized here; a longer
/// history is finished by [`PlaybackHistory::spawn_stats_backfill`].
fn install_track_stats(connection: &Connection) -> Result<(), String> {
    let triggers: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'playback_track_stats_%'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let exists = |sql: &str| -> Result<bool, String> {
        connection
            .query_row(sql, [], |row| row.get(0))
            .map_err(|e| e.to_string())
    };
    let tracked = exists(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='playback_track_stats_state')",
    )? && exists("SELECT EXISTS(SELECT 1 FROM playback_track_stats_state)")?;
    if triggers != TRACK_STATS_TRIGGERS || !tracked {
        let transaction = connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        transaction
            .execute_batch(TRACK_STATS_SQL)
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
    }
    backfill_track_stats(connection, TRACK_STATS_BATCH)?;
    Ok(())
}

fn track_stats_complete(connection: &Connection) -> Result<bool, String> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM playback_track_stats_state WHERE complete=1)",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
thread_local! {
    static BACKFILL_CURSOR_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Adds the next `batch` plays and records how far it got, atomically. True once complete.
fn backfill_track_stats(connection: &Connection, batch: usize) -> Result<bool, String> {
    if track_stats_complete(connection)? {
        return Ok(true);
    }
    // The cursor is read under the write lock: another handle on this file must not
    // summarize the same batch.
    let transaction = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let state: Option<(Option<String>, bool)> = transaction
        .query_row(
            "SELECT done,complete FROM playback_track_stats_state WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let done = match state {
        Some((done, false)) => done,
        // A missing row is rebuilt at the next open.
        _ => return Ok(true),
    };
    #[cfg(test)]
    if let Some(interrupt) = BACKFILL_CURSOR_READ.take() {
        interrupt();
    }
    // Every session id sorts at or after ''.
    let (after, from) = match done {
        Some(done) => (">", done),
        None => (">=", String::new()),
    };
    let last: Option<String> = transaction
        .query_row(
            &format!("SELECT session_id FROM playback_history WHERE session_id{after}?1 ORDER BY session_id LIMIT 1 OFFSET ?2"),
            params![from, batch.saturating_sub(1) as i64],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let mut range = format!("session_id{after}?1");
    let mut values = vec![from];
    if let Some(last) = &last {
        range.push_str(" AND session_id<=?2");
        values.push(last.clone());
    }
    // `+` keeps SQLite on the session id range instead of scanning the track id index.
    transaction
        .execute(
            &format!(
                "INSERT INTO playback_track_stats(track_id,plays,last_played)
                 SELECT json_extract(track_json,'$.id'),count(*),max(julianday(played_at)) FROM playback_history
                 WHERE {range} AND +json_extract(track_json,'$.id') IS NOT NULL
                 GROUP BY +json_extract(track_json,'$.id')
                 ON CONFLICT(track_id) DO UPDATE SET plays=plays+excluded.plays,
                   last_played=max(coalesce(last_played,excluded.last_played),coalesce(excluded.last_played,last_played))"
            ),
            params_from_iter(values.iter()),
        )
        .map_err(|e| e.to_string())?;
    let complete = last.is_none();
    transaction
        .execute(
            "UPDATE playback_track_stats_state SET done=COALESCE(?1,done),complete=?2 WHERE id=1",
            params![last, complete],
        )
        .map_err(|e| e.to_string())?;
    transaction.commit().map_err(|e| e.to_string())?;
    Ok(complete)
}

impl PlayStatsSource for PlaybackHistory {
    fn play_stats_revision(&self) -> Result<Option<(u64, i64)>, String> {
        self.mirror_revision().map(Some)
    }

    fn play_stats(&self) -> Result<Vec<PlayStat>, String> {
        let connection = self.lock_connection()?;
        let mut statement = connection
            .prepare_cached(if track_stats_complete(&connection)? {
                "SELECT track_id,plays,last_played FROM playback_track_stats"
            } else {
                TRACK_STATS_FROM_HISTORY
            })
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(PlayStat {
                    track_id: row.get(0)?,
                    plays: row.get(1)?,
                    last_played: row.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
}

/// The history page fails as a whole on one track it cannot read.
fn readable_play(payload: &Value) -> bool {
    Track::deserialize(&payload["track"]).is_ok()
}

fn insert_synced_play(
    connection: &Connection,
    session_id: &str,
    payload: &Value,
) -> Result<(), String> {
    connection
        .execute(
            "INSERT OR IGNORE INTO playback_history(session_id, played_at, provider, track_json, chapter_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session_id,
                payload["playedAt"].as_str().unwrap_or_default(),
                payload["provider"].as_str().unwrap_or_default(),
                payload["track"].to_string(),
                payload["chapter"].as_object().map(|_| payload["chapter"].to_string()),
            ],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Persistent playback history, stored independently from the library database.
pub struct PlaybackHistory {
    wal_path: Option<std::path::PathBuf>,
    connection: Mutex<Connection>,
    library_barrier: burrata_store::storage::LibraryWriteBarrier,
    /// Dropped after the connection (see [`PlaybackHistory::hold`]).
    keep_alive: std::sync::OnceLock<Box<dyn std::any::Any + Send + Sync>>,
}

pub struct HistoryRestoreFreeze {
    history: Arc<PlaybackHistory>,
    armed: bool,
}
impl HistoryRestoreFreeze {
    pub fn keep_frozen(&mut self) {
        self.armed = false;
    }
}
impl Drop for HistoryRestoreFreeze {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(connection) = self.history.connection.lock() {
                let _ = connection.execute_batch("PRAGMA query_only=OFF;");
            }
        }
    }
}

impl PlaybackHistory {
    /// Like `Store::hold`.
    pub fn hold(&self, guard: impl std::any::Any + Send + Sync) {
        let _ = self.keep_alive.set(Box::new(guard));
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_barrier(path, Arc::new(tokio::sync::RwLock::new(())))
    }

    pub fn open_with_barrier(
        path: &Path,
        library_barrier: burrata_store::storage::LibraryWriteBarrier,
    ) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let connection = Connection::open(path).map_err(|e| e.to_string())?;
        burrata_store::track_sort_text::register_sqlite(&connection)?;
        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA journal_size_limit = 8388608;
             CREATE TABLE IF NOT EXISTS playback_history (
               session_id TEXT PRIMARY KEY NOT NULL,
               played_at TEXT NOT NULL,
               provider TEXT NOT NULL,
               track_json TEXT NOT NULL,
               chapter_json TEXT
             );
             CREATE TABLE IF NOT EXISTS playback_history_deletions (
               session_id TEXT PRIMARY KEY NOT NULL
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS playback_history_played_at ON playback_history(played_at DESC);
             CREATE INDEX IF NOT EXISTS playback_history_track_id ON playback_history(json_extract(track_json,'$.id'),played_at DESC);",
        ).map_err(|e| e.to_string())?;
        install_track_stats(&connection)?;
        Ok(Self {
            wal_path: Some(std::path::PathBuf::from(format!("{}-wal", path.display()))),
            connection: Mutex::new(connection),
            library_barrier,
            keep_alive: Default::default(),
        })
    }

    /// Finishes summarizing an older history without delaying launch. Hosts call this once after
    /// opening; an interrupted run continues at the next launch.
    pub fn spawn_stats_backfill(self: &Arc<Self>) -> Option<Worker> {
        if self
            .lock_connection()
            .and_then(|connection| track_stats_complete(&connection))
            .unwrap_or(true)
        {
            return None;
        }
        let history = self.clone();
        Worker::spawn("burrata-statistics", move |stop| loop {
            if stop.requested() {
                break;
            }
            match history.backfill_stats_step(TRACK_STATS_BATCH) {
                Ok(true) => break,
                // Leave room for playback to record and pages to sort between batches.
                Ok(false) => {
                    stop.sleep(std::time::Duration::from_millis(50));
                }
                Err(error) => {
                    eprintln!("playback statistics will finish at the next launch: {error}");
                    break;
                }
            }
        })
        .ok()
    }

    fn backfill_stats_step(&self, batch: usize) -> Result<bool, String> {
        // Not during a restore: it compares the change count taken at its recovery snapshot.
        let Ok(_writer) = self.library_barrier.try_read() else {
            return Ok(false);
        };
        backfill_track_stats(&*self.lock_connection()?, batch)
    }

    pub fn checkpoint_wal_if_large(
        &self,
        threshold: u64,
        busy_timeout: std::time::Duration,
    ) -> Result<burrata_store::storage::CheckpointOutcome, String> {
        burrata_store::storage::checkpoint_if_wal_large(
            &self.connection,
            self.wal_path.as_deref(),
            threshold,
            busy_timeout,
        )
    }

    pub fn checkpoint_wal(
        &self,
        busy_timeout: std::time::Duration,
    ) -> Result<burrata_store::storage::CheckpointOutcome, String> {
        burrata_store::storage::checkpoint_locked(&self.connection, busy_timeout)
    }

    fn lock_connection(&self) -> Result<MutexGuard<'_, Connection>, String> {
        let connection = self.connection.lock().map_err(|e| e.to_string())?;
        Ok(connection)
    }

    pub fn freeze_for_restore(
        self: &Arc<Self>,
        permit: &burrata_store::storage::RestorePermit,
        expected_change_count: u64,
    ) -> Result<HistoryRestoreFreeze, String> {
        if !permit.belongs_to(&self.library_barrier) {
            return Err("Restore permit belongs to another library profile".into());
        }
        let connection = self.connection.lock().map_err(|e| e.to_string())?;
        let current: u64 = connection
            .query_row("SELECT total_changes()", [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        if current != expected_change_count {
            return Err("Playback history changed after the restore recovery snapshot; inspect and retry restore".into());
        }
        connection
            .execute_batch("PRAGMA query_only=ON;")
            .map_err(|e| e.to_string())?;
        Ok(HistoryRestoreFreeze {
            history: self.clone(),
            armed: true,
        })
    }

    pub fn change_count_for_restore(
        &self,
        permit: &burrata_store::storage::RestorePermit,
    ) -> Result<u64, String> {
        if !permit.belongs_to(&self.library_barrier) {
            return Err("Restore permit belongs to another library profile".into());
        }
        self.connection
            .lock()
            .map_err(|e| e.to_string())?
            .query_row("SELECT total_changes()", [], |row| row.get(0))
            .map_err(|e| e.to_string())
    }

    /// Run a read-only snapshot operation while holding the history
    /// connection mutex. Backup coordination acquires Store first, then this
    /// lock, so both database snapshots represent one quiesced pair.
    pub fn with_backup_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let connection = self.lock_connection()?;
        operation(&connection)
    }

    /// Record one successful start. Repeated calls for the same playback session (such as resume)
    /// are ignored by the session primary key. Callers should use a new UUID for each new start.
    pub fn mirror_revision(&self) -> Result<(u64, i64), String> {
        let connection = self.lock_connection()?;
        let external = connection
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        Ok((connection.total_changes(), external))
    }
    /// Every play as `(session id, payload)` for device sync.
    pub fn sync_export(&self) -> Result<Vec<(String, Value)>, String> {
        let connection = self.lock_connection()?;
        let mut statement = connection
            .prepare("SELECT session_id, played_at, provider, track_json, chapter_json FROM playback_history")
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                let track: String = row.get(3)?;
                let chapter: Option<String> = row.get(4)?;
                Ok((
                    row.get::<_, String>(0)?,
                    serde_json::json!({
                        "playedAt": row.get::<_, String>(1)?,
                        "provider": row.get::<_, String>(2)?,
                        "track": serde_json::from_str::<Value>(&track).unwrap_or(Value::Null),
                        "chapter": chapter.and_then(|c| serde_json::from_str::<Value>(&c).ok()),
                    }),
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    /// Whether the owner deleted or cleared this play here, on this history file.
    fn deletion_recorded(&self, session_id: &str) -> Result<bool, String> {
        self.lock_connection()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM playback_history_deletions WHERE session_id=?1)",
                [session_id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    }

    /// Delete the plays `filter` selects and record that the owner did.
    fn delete_recorded(&self, filter: &str, session_id: Option<&str>) -> Result<usize, String> {
        let connection = self.lock_connection()?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                &format!("INSERT OR IGNORE INTO playback_history_deletions SELECT session_id FROM playback_history{filter}"),
                params_from_iter(session_id),
            )
            .map_err(|e| e.to_string())?;
        let removed = transaction
            .execute(
                &format!("DELETE FROM playback_history{filter}"),
                params_from_iter(session_id),
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(removed)
    }

    /// Put lost plays back in one transaction; returns how many have no readable track.
    fn restore_plays(&self, plays: &[(String, Value)]) -> Result<usize, String> {
        let connection = self.lock_connection()?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let mut unreadable = 0;
        for (session_id, payload) in plays {
            if readable_play(payload) {
                insert_synced_play(&transaction, session_id, payload)?;
            } else {
                unreadable += 1;
            }
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(unreadable)
    }

    /// Insert or remove one synced play. Existing sessions are left as they are.
    pub fn sync_apply(
        &self,
        session_id: &str,
        deleted: bool,
        payload: &Value,
    ) -> Result<(), String> {
        if deleted {
            // Only a deletion the owner made removes a play (see `explicit_deletion`). The
            // row may be gone already: still record it, so that a Merge leaves it out.
            if *payload == burrata_store::storage::device_sync::explicit_deletion() {
                let connection = self.lock_connection()?;
                connection
                    .execute(
                        "INSERT OR IGNORE INTO playback_history_deletions VALUES(?1)",
                        [session_id],
                    )
                    .map_err(|e| e.to_string())?;
                connection
                    .execute(
                        "DELETE FROM playback_history WHERE session_id = ?1",
                        [session_id],
                    )
                    .map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        let connection = self.lock_connection()?;
        // Not applied: reporting success would make the next collection read the
        // missing play as a deletion and send it to every device.
        if !readable_play(payload) {
            return Err("The play has no readable track".into());
        }
        insert_synced_play(&connection, session_id, payload)
    }

    pub fn record(
        &self,
        session_id: &str,
        provider: &str,
        track: &Track,
        chapter: Option<Value>,
    ) -> Result<bool, String> {
        self.record_at(
            session_id,
            provider,
            track,
            chapter,
            &Utc::now().to_rfc3339(),
        )
    }

    fn record_at(
        &self,
        session_id: &str,
        provider: &str,
        track: &Track,
        chapter: Option<Value>,
        played_at: &str,
    ) -> Result<bool, String> {
        let track_json = serde_json::to_string(track).map_err(|e| e.to_string())?;
        let chapter_json = chapter
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| e.to_string())?;
        let connection = self.lock_connection()?;
        let changed = connection.execute(
            "INSERT OR IGNORE INTO playback_history(session_id, played_at, provider, track_json, chapter_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session_id, played_at, provider, track_json, chapter_json],
        ).map_err(|e| e.to_string())?;
        Ok(changed == 1)
    }

    /// Record a successful playback after resolving only placeholder fields from the
    /// current library row with the same stable Track ID.
    pub fn record_enriched(
        &self,
        store: &Store,
        session_id: &str,
        provider: &str,
        track: &Track,
        chapter: Option<Value>,
    ) -> Result<bool, String> {
        let track = enrich_track(store, track.clone())?;
        self.record(session_id, provider, &track, chapter)
    }

    /// Record an identified song only when the caller confirms it was heard during
    /// an active station session. `occurrence_key` must stay stable for retries of
    /// one transition and differ when the same song is heard again later.
    pub fn record_radio_occurrence(
        &self,
        store: &Store,
        listening_session_id: &str,
        occurrence_key: &str,
        listened_at: &str,
        station: &RadioStation,
        metadata: &RadioTrackMetadata,
    ) -> Result<bool, String> {
        self.write_radio_occurrence(
            store,
            listening_session_id,
            occurrence_key,
            listened_at,
            station,
            metadata,
            false,
        )
    }

    pub(crate) fn write_radio_occurrence(
        &self,
        store: &Store,
        listening_session_id: &str,
        occurrence_key: &str,
        listened_at: &str,
        station: &RadioStation,
        metadata: &RadioTrackMetadata,
        correcting_early_tag: bool,
    ) -> Result<bool, String> {
        if listening_session_id.trim().is_empty()
            || occurrence_key.trim().is_empty()
            || station.id.trim().is_empty()
            || metadata.station_id != station.id
            || metadata.title.trim().is_empty()
        {
            return Err(
                "Radio history occurrence is missing its listening identity or song metadata"
                    .into(),
            );
        }
        let listened_at = DateTime::parse_from_rfc3339(listened_at)
            .map_err(|_| "Radio listening time must be RFC3339")?
            .with_timezone(&Utc)
            .to_rfc3339();
        // Capture is optional; an unavailable target must not discard listening history.
        if burrata_providers::radio::auto_add_played_radio_track(store, station, metadata).is_err()
        {
            eprintln!("Radio playlist capture unavailable; listening history continues");
        }
        if !include_radio_songs_in_history(store)? {
            return Ok(false);
        }
        // Never attach the live station stream as a past-song source.
        let track = radio_song_track(station, metadata);
        // A reusable stable track row lets existing play/queue/playlist tools act
        // on the history item; it represents the identified song, never the live
        // stream URL.
        store.cache_track(&track)?;
        let occurrence_hash = format!(
            "{:x}",
            Sha256::digest(
                format!(
                    "{}\n{}\n{}",
                    listening_session_id.trim(),
                    station.id,
                    occurrence_key.trim()
                )
                .as_bytes()
            )
        );
        let session_id = format!("radio:{occurrence_hash}");
        let track_json = serde_json::to_string(&track).map_err(|e| e.to_string())?;
        let connection = self.lock_connection()?;
        if correcting_early_tag {
            // Only correct this session's provisional row. Never recreate a
            // deleted row or overwrite a different airing of the same song.
            return connection.execute(
                "UPDATE playback_history SET played_at=?2, track_json=?3 WHERE session_id=?1 AND provider='radio'",
                params![session_id, listened_at, track_json],
            ).map(|changed| changed == 1).map_err(|e| e.to_string());
        }
        let already_recorded: Option<i64> = connection
            .query_row(
                "SELECT 1 FROM playback_history WHERE session_id=?1",
                [session_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if already_recorded.is_some() {
            return Ok(false);
        }
        // Re-tunes, metadata flips and manual identification may describe an
        // airing that is already the station's latest row; that row stands for it.
        if radio_airing_already_recorded(&connection, &station.id, metadata, &listened_at)? {
            return Ok(true);
        }
        let changed = connection
            .execute(
                "INSERT OR IGNORE INTO playback_history(session_id, played_at, provider, track_json, chapter_json) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![session_id, listened_at, "radio", track_json, Option::<String>::None],
            )
            .map_err(|e| e.to_string())?;
        Ok(changed == 1)
    }

    /// Deterministic key for a manual identification of one airing, so repeating
    /// the action cannot create a second occurrence.
    pub fn manual_radio_occurrence_key(
        station_id: &str,
        metadata: &RadioTrackMetadata,
        airing: Option<&str>,
    ) -> String {
        let digest = Sha256::digest(
            format!(
                "{}\n{}\n{}\n{}",
                station_id,
                fold_song_text(&metadata.artist),
                radio_title_key(&metadata.title),
                airing.unwrap_or("")
            )
            .as_bytes(),
        );
        format!("manual:{digest:x}")
    }

    pub fn list(&self, limit: u32, offset: u32) -> Result<Vec<PlaybackHistoryEntry>, String> {
        let connection = self.lock_connection()?;
        let mut statement = connection.prepare(
            "SELECT session_id, played_at, provider, track_json, chapter_json FROM playback_history ORDER BY played_at DESC, rowid DESC LIMIT ?1 OFFSET ?2",
        ).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(params![limit.clamp(1, 500), offset], |row| {
                let track_json: String = row.get(3)?;
                let chapter_json: Option<String> = row.get(4)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    track_json,
                    chapter_json,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.map(|row| {
            let (session_id, played_at, provider, track_json, chapter_json) =
                row.map_err(|e| e.to_string())?;
            Ok(PlaybackHistoryEntry {
                session_id,
                played_at,
                provider,
                track: serde_json::from_str(&track_json).map_err(|e| e.to_string())?,
                chapter: chapter_json
                    .map(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
                    .transpose()?,
            })
        })
        .collect()
    }

    /// Build a read-only summary from persisted successful playback sessions and actual
    /// Library, playlist, and on-disk asset state. Queue duplicates are not inferred.
    pub fn track_library_summary(
        &self,
        store: &Store,
        track_id: &str,
    ) -> Result<TrackLibrarySummary, String> {
        self.track_library_summary_for_song(store, track_id, None, None)
    }

    /// Like `track_library_summary`, but radio identities never collide: a live
    /// station track (`radio:<station>`) is scoped to the supplied song, and
    /// radio songs also match legacy rows by normalized artist and title.
    pub fn track_library_summary_for_song(
        &self,
        store: &Store,
        track_id: &str,
        song_artist: Option<&str>,
        song_title: Option<&str>,
    ) -> Result<TrackLibrarySummary, String> {
        if track_id.trim().is_empty() || track_id.len() > 1024 {
            return Err("Track identity is invalid".into());
        }
        let connection = self.lock_connection()?;
        let mut played_occurrences: Vec<TrackPlaybackOccurrence> = if track_id.starts_with("radio:")
            || track_id.starts_with("radio_song:")
        {
            radio_song_occurrences(&connection, track_id, song_artist, song_title)?
        } else {
            let mut statement = connection
                    .prepare(
                        "SELECT session_id, played_at FROM playback_history
                         WHERE json_extract(track_json,'$.id')=?1
                         ORDER BY julianday(played_at) IS NULL ASC,julianday(played_at) DESC,rowid DESC",
                    )
                    .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map([track_id], |row| {
                    Ok(TrackPlaybackOccurrence {
                        session_id: row.get(0)?,
                        played_at: row.get(1)?,
                    })
                })
                .map_err(|error| error.to_string())?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?;
            rows
        };
        let play_count = played_occurrences.len();
        played_occurrences.truncate(101);
        let played_at_has_more = played_occurrences.len() > 100;
        played_occurrences.truncate(100);
        let played_at = played_occurrences
            .iter()
            .map(|occurrence| occurrence.played_at.clone())
            .collect();
        drop(connection);

        let playlists = store
            .track_collection_memberships(track_id)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|(id, name)| TrackPlaylistMembership { id, name })
            .collect();
        let in_library = store
            .get_library_track(track_id)
            .map_err(|error| error.to_string())?
            .is_some();
        let downloaded = store
            .list_track_files(track_id)
            .map_err(|error| error.to_string())?
            .iter()
            .any(|asset| Path::new(&asset.path).is_file());
        Ok(TrackLibrarySummary {
            track_id: track_id.to_owned(),
            play_count,
            played_at,
            played_occurrences,
            played_at_has_more,
            playlists,
            in_library,
            downloaded,
        })
    }

    pub fn list_enriched(
        &self,
        store: &Store,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<PlaybackHistoryEntry>, String> {
        self.list(limit, offset)?
            .into_iter()
            .map(|entry| enrich_entry(store, entry))
            .collect()
    }

    pub fn get(
        &self,
        store: &Store,
        session_id: &str,
    ) -> Result<Option<PlaybackHistoryEntry>, String> {
        self.get_enriched(store, session_id)
    }

    pub fn get_enriched(
        &self,
        store: &Store,
        session_id: &str,
    ) -> Result<Option<PlaybackHistoryEntry>, String> {
        let connection = self.lock_connection()?;
        let row = connection
            .query_row(
                "SELECT session_id, played_at, provider, track_json, chapter_json FROM playback_history WHERE session_id=?1",
                [session_id],
                raw_history_row,
            )
            .optional()
            .map_err(|e| e.to_string())?;
        drop(connection);
        row.map(decode_history_row)
            .transpose()?
            .map(|entry| enrich_entry(store, entry))
            .transpose()
    }

    /// Search every row matching provider/date bounds, enriching snapshot placeholders
    /// before applying the literal text query and page window. Rows are streamed in
    /// stable SQL order; only the requested result page is retained in memory.
    pub fn search(
        &self,
        store: &Store,
        options: PlaybackHistorySearchOptions,
    ) -> Result<PlaybackHistoryPage, String> {
        if options
            .availability
            .as_deref()
            .is_some_and(|value| !matches!(value, "all" | "downloaded" | "not-downloaded"))
        {
            return Err("Unsupported playback history downloaded status".into());
        }
        let query = options
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty());
        let provider = options
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        if options
            .min_duration_seconds
            .is_some_and(|value| !value.is_finite() || value < 0.0)
            || options
                .max_duration_seconds
                .is_some_and(|value| !value.is_finite() || value < 0.0)
        {
            return Err("Duration bounds must be finite and nonnegative".into());
        }
        if options
            .min_duration_seconds
            .zip(options.max_duration_seconds)
            .is_some_and(|(min, max)| min > max)
        {
            return Err("Minimum duration must not exceed maximum duration".into());
        }
        if options.sort_field.as_deref().is_some_and(|field| {
            !matches!(
                field,
                "sourceOrder"
                    | "title"
                    | "artist"
                    | "album"
                    | "duration"
                    | "releaseDate"
                    | "dateAdded"
                    | "bpm"
                    | "key"
                    | "plays"
                    | "views"
            )
        }) {
            return Err("Unsupported playback history sort field".into());
        }
        if options
            .direction
            .as_deref()
            .is_some_and(|direction| !matches!(direction, "asc" | "desc"))
        {
            return Err("Playback history sort direction must be asc or desc".into());
        }
        let mut filters = Vec::new();
        let mut values = Vec::<SqlValue>::new();
        let duration_sql = burrata_store::track_sort_sql::duration_expression("track_json");
        if let Some(provider) = provider {
            if provider.eq_ignore_ascii_case("non-radio") {
                filters.push("lower(provider)<>'radio'".to_owned());
            } else {
                filters.push(format!("lower(provider)=lower(?{})", values.len() + 1));
                values.push(provider.to_owned().into());
            }
        }
        if let Some(station_id) = options
            .station_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            filters.push(format!(
                "json_extract(track_json,'$.provenance.radioStationId')=?{}",
                values.len() + 1
            ));
            values.push(station_id.to_owned().into());
        }
        if let Some(from) = options.from.as_deref() {
            let (value, _) = normalize_date_bound(from, false)?;
            filters.push(format!(
                "julianday(played_at)>=julianday(?{})",
                values.len() + 1
            ));
            values.push(value.into());
        }
        if let Some(to) = options.to.as_deref() {
            let (value, exclusive) = normalize_date_bound(to, true)?;
            let operator = if exclusive { "<" } else { "<=" };
            filters.push(format!(
                "julianday(played_at){operator}julianday(?{})",
                values.len() + 1
            ));
            values.push(value.into());
        }
        if let Some(minimum) = options.min_duration_seconds {
            filters.push(format!("({duration_sql})>=?{}", values.len() + 1));
            values.push(minimum.into());
        }
        if let Some(maximum) = options.max_duration_seconds {
            filters.push(format!("({duration_sql})<=?{}", values.len() + 1));
            values.push(maximum.into());
        }
        let where_sql = if filters.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", filters.join(" AND "))
        };
        let order_sql = history_order_sql(&options);
        let offset = options.offset as usize;
        let limit = options.limit.clamp(1, 500) as usize;
        let query = query.map(str::to_lowercase);
        let downloaded_filter = match options.availability.as_deref() {
            Some("downloaded") => Some(true),
            Some("not-downloaded") => Some(false),
            _ => None,
        };
        if query.is_none() && downloaded_filter.is_none() {
            let (total, raw_entries) = {
                let connection = self.lock_connection()?;
                let count_sql = format!("SELECT COUNT(*) FROM playback_history{where_sql}");
                let total: i64 = connection
                    .query_row(&count_sql, params_from_iter(values.iter()), |row| {
                        row.get(0)
                    })
                    .map_err(|e| e.to_string())?;
                let mut page_values = values.clone();
                let limit_parameter = page_values.len() + 1;
                let offset_parameter = page_values.len() + 2;
                page_values.push(SqlValue::Integer(limit as i64));
                page_values.push(SqlValue::Integer(offset as i64));
                let page_sql = format!(
                    "SELECT session_id, played_at, provider, track_json, chapter_json FROM playback_history{where_sql} ORDER BY {order_sql} LIMIT ?{limit_parameter} OFFSET ?{offset_parameter}"
                );
                let mut statement = connection.prepare(&page_sql).map_err(|e| e.to_string())?;
                let raw_entries = statement
                    .query_map(params_from_iter(page_values.iter()), raw_history_row)
                    .map_err(|e| e.to_string())?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                (
                    usize::try_from(total.max(0)).unwrap_or(usize::MAX),
                    raw_entries,
                )
            };
            let mut items = Vec::with_capacity(raw_entries.len());
            for raw in raw_entries {
                items.push(enrich_entry(store, decode_history_row(raw)?)?);
            }
            return Ok(PlaybackHistoryPage {
                has_more: offset.saturating_add(items.len()) < total,
                items,
                total,
            });
        }
        // Resolve the stable history ordering while holding the history mutex,
        // then release it before enriching against Store. This avoids a
        // History→Store lock inversion with coordinated backups (Store→History).
        let row_ids = {
            let connection = self.lock_connection()?;
            let sql = format!("SELECT rowid FROM playback_history{where_sql} ORDER BY {order_sql}");
            let mut statement = connection.prepare(&sql).map_err(|e| e.to_string())?;
            let mut rows = statement
                .query(params_from_iter(values.iter()))
                .map_err(|e| e.to_string())?;
            let mut row_ids = Vec::new();
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                row_ids.push(row.get::<_, i64>(0).map_err(|e| e.to_string())?);
            }
            row_ids
        };
        let mut total = 0usize;
        let mut items = Vec::with_capacity(limit);
        // Availability is per listing, except for deleted listings whose paths
        // belong to individual snapshots. Keep resolved results across chunks.
        let mut resolved = HashMap::new();
        for ids in row_ids.chunks(256) {
            let placeholders = (1..=ids.len())
                .map(|index| format!("?{index}"))
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT rowid, session_id, played_at, provider, track_json, chapter_json FROM playback_history WHERE rowid IN ({placeholders})"
            );
            let mut raw_entries = {
                let connection = self.lock_connection()?;
                let mut statement = connection.prepare(&sql).map_err(|e| e.to_string())?;
                let values = ids
                    .iter()
                    .copied()
                    .map(SqlValue::Integer)
                    .collect::<Vec<_>>();
                let mut rows = statement
                    .query(params_from_iter(values.iter()))
                    .map_err(|e| e.to_string())?;
                let mut entries = HashMap::with_capacity(ids.len());
                while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                    let row_id = row.get::<_, i64>(0).map_err(|e| e.to_string())?;
                    let raw: RawHistoryEntry = (
                        row.get(1).map_err(|e| e.to_string())?,
                        row.get(2).map_err(|e| e.to_string())?,
                        row.get(3).map_err(|e| e.to_string())?,
                        row.get(4).map_err(|e| e.to_string())?,
                        row.get(5).map_err(|e| e.to_string())?,
                    );
                    entries.insert(row_id, decode_history_row(raw)?);
                }
                entries
            };
            let matches = |entry: &PlaybackHistoryEntry, current: Option<&Track>| {
                query.as_ref().is_none_or(|query| {
                    let text = history_search_text(entry, current);
                    query.split_whitespace().all(|term| text.contains(term))
                })
            };
            let needs_text = |track: &Track| {
                query.is_some()
                    && (placeholder_title(track) || unknown_artist(track) || missing_album(track))
            };
            let mut needed: HashMap<&str, Vec<&PlaybackHistoryEntry>> = HashMap::new();
            for entry in raw_entries.values() {
                let track = &entry.track;
                if resolved.contains_key(&track.id) {
                    continue;
                }
                if needs_text(track) || (downloaded_filter.is_some() && matches(entry, None)) {
                    needed.entry(&track.id).or_default().push(entry);
                }
            }
            let listing_ids = needed.keys().copied().collect::<Vec<_>>();
            let mut batch = store.history_lookup(
                &listing_ids,
                query.is_some(),
                downloaded_filter.is_some(),
                |track| {
                    needed[track.id.as_str()]
                        .iter()
                        .any(|entry| matches(entry, Some(track)))
                },
            )?;
            for id in listing_ids {
                if !batch.contains_key(id) {
                    batch.insert(id.to_owned(), HistoryLookup::Deleted);
                }
            }
            // The IN query has no explicit order, so walk the captured rowid
            // sequence to retain the original SQL sort order.
            for row_id in ids {
                let Some(entry) = raw_entries.remove(row_id) else {
                    continue;
                };
                let lookup = batch
                    .get(&entry.track.id)
                    .or_else(|| resolved.get(&entry.track.id));
                let current = match lookup {
                    // A complete snapshot may share an ID with a rejected placeholder.
                    Some(HistoryLookup::Rejected) if needs_text(&entry.track) => continue,
                    Some(HistoryLookup::Current { metadata, .. }) => metadata.as_deref(),
                    _ => None,
                };
                if !matches(&entry, current) {
                    continue;
                }
                if let Some(wanted) = downloaded_filter {
                    let available = match lookup {
                        Some(HistoryLookup::Current { available, .. }) => *available,
                        Some(HistoryLookup::ChangedIdentity) => {
                            entry.track.local_availability == "available"
                        }
                        _ => historical_file_exists(&entry.track),
                    };
                    if wanted != available {
                        continue;
                    }
                }
                if total >= offset && items.len() < limit {
                    items.push(entry);
                }
                total += 1;
            }
            if downloaded_filter.is_some() {
                resolved.extend(
                    batch
                        .into_iter()
                        .filter(|(_, result)| !matches!(result, HistoryLookup::Rejected)),
                );
            }
        }
        let page_ids = items
            .iter()
            .map(|entry| entry.track.id.as_str())
            .collect::<Vec<_>>();
        let tracks = store.history_page_tracks(&page_ids)?;
        for entry in &mut items {
            let current = tracks.get(&entry.track.id);
            apply_history_track(&mut entry.track, current);
        }
        Ok(PlaybackHistoryPage {
            has_more: offset.saturating_add(items.len()) < total,
            items,
            total,
        })
    }

    /// Number of recorded plays.
    pub fn count(&self) -> Result<u64, String> {
        self.lock_connection()?
            .query_row("SELECT COUNT(*) FROM playback_history", [], |row| {
                row.get(0)
            })
            .map_err(|e| e.to_string())
    }

    /// Delete one recorded play by its session id. Returns whether a row existed,
    /// so repeating a removal is harmless.
    pub fn remove_entry(&self, session_id: &str) -> Result<bool, String> {
        Ok(self.delete_recorded(" WHERE session_id = ?1", Some(session_id))? > 0)
    }

    pub fn clear(&self) -> Result<(), String> {
        self.delete_recorded("", None)?;
        Ok(())
    }

    pub fn contains_session(&self, session_id: &str) -> Result<bool, String> {
        let connection = self.lock_connection()?;
        connection
            .query_row(
                "SELECT 1 FROM playback_history WHERE session_id = ?1",
                [session_id],
                |_| Ok(()),
            )
            .optional()
            .map(|value| value.is_some())
            .map_err(|e| e.to_string())
    }
}

fn history_order_sql(options: &PlaybackHistorySearchOptions) -> String {
    let chronological = if options
        .sort
        .as_deref()
        .is_some_and(|sort| sort.eq_ignore_ascii_case("oldest"))
    {
        "played_at ASC, rowid ASC"
    } else {
        "played_at DESC, rowid DESC"
    };
    let field = options.sort_field.as_deref().unwrap_or("sourceOrder");
    if field == "sourceOrder" {
        if let Some(direction) = options.direction.as_deref() {
            return if direction == "asc" {
                "played_at ASC, rowid ASC".to_owned()
            } else {
                "played_at DESC, rowid DESC".to_owned()
            };
        }
        return chronological.to_owned();
    }
    let Some(expression) = burrata_store::track_sort_sql::expression(field, "track_json") else {
        return chronological.to_owned();
    };
    let direction = if options.direction.as_deref() == Some("desc") {
        "DESC"
    } else {
        "ASC"
    };
    format!("({expression}) IS NULL ASC, {expression} {direction}, played_at DESC, rowid DESC")
}

type RawHistoryEntry = (String, String, String, String, Option<String>);

/// Minimum window in which the same song on the same station is one airing.
const RADIO_AIRING_WINDOW_SECONDS: i64 = 8 * 60;

const CREDIT_STOP_WORDS: [&str; 7] = ["and", "feat", "ft", "featuring", "with", "the", "x"];

fn credit_tokens(folded_artist: &str) -> Vec<&str> {
    folded_artist
        .split(' ')
        .filter(|token| !token.is_empty() && !CREDIT_STOP_WORDS.iter().any(|word| word == token))
        .collect()
}

/// Same song when the folded titles match and the folded artists are equal or
/// share a credit (alternate-credit swaps such as "A feat. B" versus "A").
fn same_radio_song_identity(
    left_artist: &str,
    left_title: &str,
    right_artist: &str,
    right_title: &str,
) -> bool {
    // Keep musical accidentals distinct, just as the on-air comparison does.
    let (left_title, right_title) = (radio_title_key(left_title), radio_title_key(right_title));
    if left_title.is_empty() || left_title != right_title {
        return false;
    }
    let (left_artist, right_artist) = (fold_song_text(left_artist), fold_song_text(right_artist));
    if left_artist == right_artist {
        return true;
    }
    let right_tokens = credit_tokens(&right_artist);
    credit_tokens(&left_artist)
        .iter()
        .any(|token| right_tokens.contains(token))
}

/// True when the station's most recent radio row is the same song and was
/// recorded within the airing window of `listened_at`.
fn radio_airing_already_recorded(
    connection: &Connection,
    station_id: &str,
    metadata: &RadioTrackMetadata,
    listened_at: &str,
) -> Result<bool, String> {
    let latest: Option<(String, Option<String>, Option<String>)> = connection
        .query_row(
            "SELECT played_at, json_extract(track_json,'$.artist'), json_extract(track_json,'$.title')
             FROM playback_history
             WHERE provider='radio'
               AND COALESCE(json_extract(track_json,'$.provenance.radioStationId'),
                            json_extract(track_json,'$.provenance.stationId'))=?1
             ORDER BY julianday(played_at) IS NULL ASC,julianday(played_at) DESC,rowid DESC
             LIMIT 1",
            [station_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((played_at, artist, title)) = latest else {
        return Ok(false);
    };
    let (Ok(previous), Ok(now)) = (
        DateTime::parse_from_rfc3339(&played_at),
        DateTime::parse_from_rfc3339(listened_at),
    ) else {
        return Ok(false);
    };
    let within_window =
        now.signed_duration_since(previous).num_seconds().abs() < RADIO_AIRING_WINDOW_SECONDS;
    Ok(within_window
        && same_radio_song_identity(
            artist.as_deref().unwrap_or(""),
            title.as_deref().unwrap_or(""),
            &metadata.artist,
            &metadata.title,
        ))
}

/// Lowercase and drop punctuation so credits that differ only in case, spacing
/// or punctuation compare as the same song text.
fn fold_song_text(value: &str) -> String {
    value
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Plays for a radio identity. Station tracks (`radio:<station>`) carry no song
/// identity, so they only count plays of the supplied song; they never match
/// rows by the shared station id. Radio songs match their own id plus legacy
/// radio rows with the same folded artist and title.
fn radio_song_occurrences(
    connection: &Connection,
    track_id: &str,
    song_artist: Option<&str>,
    song_title: Option<&str>,
) -> Result<Vec<TrackPlaybackOccurrence>, String> {
    let is_song_id = track_id.starts_with("radio_song:");
    let mut statement = connection
        .prepare(
            "SELECT session_id, played_at, provider, json_extract(track_json,'$.id'),
                    json_extract(track_json,'$.artist'), json_extract(track_json,'$.title')
             FROM playback_history
             WHERE provider='radio' OR json_extract(track_json,'$.id')=?1
             ORDER BY julianday(played_at) IS NULL ASC,julianday(played_at) DESC,rowid DESC",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([track_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let mut key: Option<(String, String)> = None;
    if is_song_id {
        key = rows
            .iter()
            .find(|row| row.3.as_deref() == Some(track_id))
            .map(|row| {
                (
                    fold_song_text(row.4.as_deref().unwrap_or("")),
                    radio_title_key(row.5.as_deref().unwrap_or("")),
                )
            });
    }
    if key.is_none() {
        key = match (song_artist, song_title) {
            (Some(artist), Some(title)) => Some((fold_song_text(artist), radio_title_key(title))),
            _ => None,
        };
    }
    // An empty folded title would match every untitled row.
    let key = key.filter(|(_, title)| !title.is_empty());
    Ok(rows
        .into_iter()
        .filter(|(_, _, provider, id, artist, title)| {
            (is_song_id && id.as_deref() == Some(track_id))
                || key.as_ref().is_some_and(|(key_artist, key_title)| {
                    provider == "radio"
                        && fold_song_text(artist.as_deref().unwrap_or("")) == *key_artist
                        && radio_title_key(title.as_deref().unwrap_or("")) == *key_title
                })
        })
        .map(|(session_id, played_at, ..)| TrackPlaybackOccurrence {
            session_id,
            played_at,
        })
        .collect())
}

fn raw_history_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawHistoryEntry> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn decode_history_row(
    (session_id, played_at, provider, track_json, chapter_json): RawHistoryEntry,
) -> Result<PlaybackHistoryEntry, String> {
    Ok(PlaybackHistoryEntry {
        session_id,
        played_at,
        provider,
        track: serde_json::from_str(&track_json).map_err(|e| e.to_string())?,
        chapter: chapter_json
            .map(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
            .transpose()?,
    })
}

fn enrich_entry(
    store: &Store,
    mut entry: PlaybackHistoryEntry,
) -> Result<PlaybackHistoryEntry, String> {
    entry.track = enrich_track(store, entry.track)?;
    Ok(entry)
}

fn historical_file_exists(track: &Track) -> bool {
    track
        .local_path
        .as_deref()
        .is_some_and(|path| Path::new(path).is_file())
}

fn enrich_track(store: &Store, mut historical: Track) -> Result<Track, String> {
    let current = store.get_track(&historical.id)?;
    apply_history_track(&mut historical, current.as_ref());
    Ok(historical)
}

fn apply_history_track(historical: &mut Track, current: Option<&Track>) {
    let Some(current) = current else {
        historical.local_availability = if historical_file_exists(historical) {
            "available"
        } else {
            "none"
        }
        .into();
        return;
    };
    if current.id != historical.id {
        return;
    }
    // Availability is current state, not a property of the historical play.
    historical.local_availability = current.local_availability.clone();
    historical.local_path = current.local_path.clone();
    historical.asset_id = current.asset_id.clone();
    let (title, artist, album) = history_fields(historical, Some(current));
    let fields = (
        title.to_owned(),
        artist.to_owned(),
        album.map(str::to_owned),
    );
    (historical.title, historical.artist, historical.album) = fields;
}

fn placeholder_title(track: &Track) -> bool {
    track.title.trim() == track.source_url.trim() || url::Url::parse(track.title.trim()).is_ok()
}

fn unknown_artist(track: &Track) -> bool {
    matches!(track.artist.trim(), "" | "Unknown artist")
}

fn missing_album(track: &Track) -> bool {
    // A missing album is part of the broadcast identity. The cached row may be another airing.
    track.provider != "radio_song" && track.album.as_deref().is_none_or(str::is_empty)
}

fn history_fields<'a>(
    historical: &'a Track,
    current: Option<&'a Track>,
) -> (&'a str, &'a str, Option<&'a str>) {
    let mut title = historical.title.as_str();
    let mut artist = historical.artist.as_str();
    let mut album = historical.album.as_deref();
    if let Some(current) = current {
        if placeholder_title(historical)
            && !current.title.trim().is_empty()
            && !placeholder_title(current)
        {
            title = &current.title;
        }
        if unknown_artist(historical)
            && !current.artist.trim().is_empty()
            && !current.artist.eq_ignore_ascii_case("Unknown artist")
        {
            artist = &current.artist;
        }
        if missing_album(historical) {
            album = current.album.as_deref();
        }
    }
    (title, artist, album)
}

fn history_search_text(entry: &PlaybackHistoryEntry, current: Option<&Track>) -> String {
    let provenance = &entry.track.provenance;
    let (title, artist, album) = history_fields(&entry.track, current);
    [
        title,
        artist,
        album.unwrap_or_default(),
        provenance["stationName"].as_str().unwrap_or_default(),
        provenance["station"]["name"].as_str().unwrap_or_default(),
        provenance["stationTitle"].as_str().unwrap_or_default(),
        provenance["radioProvider"].as_str().unwrap_or_default(),
        entry
            .chapter
            .as_ref()
            .and_then(|c| c["title"].as_str())
            .unwrap_or_default(),
    ]
    .join(" ")
    .to_lowercase()
}

fn normalize_date_bound(value: &str, is_to: bool) -> Result<(String, bool), String> {
    if let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        let date = if is_to {
            date.checked_add_days(Days::new(1))
                .ok_or("History date is out of range")?
        } else {
            date
        };
        let instant = date
            .and_hms_opt(0, 0, 0)
            .ok_or("History date is invalid")?
            .and_utc();
        return Ok((instant.to_rfc3339_opts(SecondsFormat::Secs, true), is_to));
    }
    let instant = DateTime::parse_from_rfc3339(value)
        .map_err(|_| "History dates must be RFC3339 or YYYY-MM-DD")?
        .with_timezone(&Utc);
    Ok((instant.to_rfc3339_opts(SecondsFormat::Nanos, true), false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::models::PlaybackRange;
    use burrata_store::storage::Store;
    use sha2::{Digest, Sha256};
    use tempfile::tempdir;

    fn track() -> Track {
        Track {
            id: "id-1".into(),
            provider: "catalog".into(),
            provider_id: "p-1".into(),
            title: "Track".into(),
            artist: "Artist".into(),
            ..Track::default()
        }
    }

    #[test]
    fn device_sync_collects_every_change_of_a_quiet_history() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        let store = crate::open_test_store(&directory.path().join("library.sqlite")).unwrap();
        let history = Arc::new(PlaybackHistory::open(&path).unwrap());
        store
            .register_sync_domain(Arc::new(HistorySync(history.clone())))
            .unwrap();
        let quiet = || {
            for _ in 0..4 {
                store.sync_collect().unwrap();
            }
            assert_eq!(store.sync_collect().unwrap(), 0);
        };
        for session in ["one", "two"] {
            quiet();
            history.record(session, "catalog", &track(), None).unwrap();
            assert_eq!(store.sync_collect().unwrap(), 1);
        }
        quiet();
        assert!(history.remove_entry("one").unwrap());
        assert_eq!(store.sync_collect().unwrap(), 1);
        quiet();
        // Another process, such as the command line.
        PlaybackHistory::open(&path)
            .unwrap()
            .record("three", "catalog", &track(), None)
            .unwrap();
        assert_eq!(store.sync_collect().unwrap(), 1);
        quiet();
        history.clear().unwrap();
        assert_eq!(store.sync_collect().unwrap(), 2);
    }

    /// A play whose song data is damaged on one device must not come back to it as a deletion.
    #[test]
    fn device_sync_never_deletes_a_play_the_other_device_could_not_read() {
        use burrata_store::storage::device_sync::{CATEGORY_HISTORY, KIND_HISTORY};
        let directory = tempdir().unwrap();
        let open = |name: &str| {
            let store = crate::open_test_store(&directory.path().join(format!("{name}.sqlite")));
            let path = directory.path().join(format!("{name}-history.sqlite"));
            let history = Arc::new(PlaybackHistory::open(&path).unwrap());
            let store = store.unwrap();
            store
                .register_sync_domain(Arc::new(HistorySync(history.clone())))
                .unwrap();
            (store, history)
        };
        let (sender, plays) = open("sender");
        let (receiver, received) = open("receiver");
        for session in ["damaged", "good"] {
            plays.record(session, "catalog", &track(), None).unwrap();
        }
        plays
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE playback_history SET track_json='null' WHERE session_id='damaged'",
                [],
            )
            .unwrap();
        let categories = [CATEGORY_HISTORY.to_string()];
        let seen = std::collections::BTreeMap::new();
        sender.sync_collect().unwrap();
        let (ops, _) = sender.sync_ops_for(&seen, &categories, 100).unwrap();
        receiver.sync_apply(&ops, &categories).unwrap();
        for _ in 0..3 {
            receiver.sync_collect().unwrap();
        }
        let keys = |history: &PlaybackHistory| {
            let rows = history.sync_export().unwrap();
            let mut keys: Vec<_> = rows.into_iter().map(|(key, _)| key).collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(&received), ["good"]);
        let kept = receiver.sync_record(KIND_HISTORY, "damaged").unwrap();
        assert!(kept.is_some());
        let (back, _) = receiver.sync_ops_for(&seen, &categories, 100).unwrap();
        assert!(back.iter().all(|op| !op.deleted));
        sender.sync_apply(&back, &categories).unwrap();
        assert_eq!(keys(&plays), ["damaged", "good"]);
    }

    type SyncedProfile = (Store, Arc<PlaybackHistory>);

    fn synced_profile(directory: &Path, name: &str) -> SyncedProfile {
        let store = crate::open_test_store(&directory.join(format!("{name}.sqlite"))).unwrap();
        let history = Arc::new(
            PlaybackHistory::open(&directory.join(format!("{name}-history.sqlite"))).unwrap(),
        );
        store
            .register_sync_domain(Arc::new(HistorySync(history.clone())))
            .unwrap();
        (store, history)
    }

    fn push(from: &Store, to: &Store) {
        use burrata_store::storage::device_sync::CATEGORY_HISTORY;
        let categories = [CATEGORY_HISTORY.to_string()];
        from.sync_collect().unwrap();
        let (ops, _) = from
            .sync_ops_for(&to.sync_vv().unwrap(), &categories, 100)
            .unwrap();
        to.sync_apply(&ops, &categories).unwrap();
    }

    #[test]
    fn maintenance_keeps_the_mark_of_a_deletion_for_late_peers() {
        use burrata_store::storage::device_sync::{CATEGORY_HISTORY, KIND_HISTORY};
        let directory = tempdir().unwrap();
        let categories = [CATEGORY_HISTORY.to_string()];
        let (a, a_plays) = synced_profile(directory.path(), "a");
        let (b, b_plays) = synced_profile(directory.path(), "b");
        let (c, c_plays) = synced_profile(directory.path(), "c");
        a_plays.record("play", "catalog", &track(), None).unwrap();
        push(&a, &b);
        push(&a, &c);
        a.sync_peer_activate("b", "B", &categories, "initiator")
            .unwrap();
        a_plays.remove_entry("play").unwrap();
        a.sync_collect().unwrap();
        // Playback details an older build left in a deletion are still removed.
        a.lock_connection()
            .unwrap()
            .execute(
                "INSERT INTO sync_records(kind,key,hlc,origin,deleted,fp,payload) VALUES(?1,'old','0','peer',1,'','{\"track\":\"private\"}')",
                [KIND_HISTORY],
            )
            .unwrap();
        let payload = |store: &Store, key: &str| -> String {
            store
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT payload FROM sync_records WHERE kind=?1 AND key=?2",
                    params![KIND_HISTORY, key],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let mark = burrata_store::storage::device_sync::explicit_deletion().to_string();
        // B is offline while maintenance scrubs, and the app restarts.
        a.sync_set_meta("history-scrub-day", "").unwrap();
        a.sync_compact().unwrap();
        assert_eq!(payload(&a, "old"), "null");
        assert_eq!(payload(&a, "play"), mark);
        drop(a);
        let (a, _a_plays) = synced_profile(directory.path(), "a");
        push(&a, &b);
        assert_eq!(b_plays.count().unwrap(), 0);
        // Compacted after 30 days, then a device with an old copy is linked.
        a.sync_peer_progress("b", Some(&b.sync_vv().unwrap()), 0, None)
            .unwrap();
        assert!(a.sync_compact_at(i64::MAX).unwrap() >= 1);
        assert_eq!(payload(&a, "play"), mark);
        drop(a);
        let (a, a_plays) = synced_profile(directory.path(), "a");
        a.sync_peer_activate("c", "C", &categories, "responder")
            .unwrap();
        for _ in 0..3 {
            push(&a, &c);
            push(&c, &a);
            push(&a, &b);
            push(&b, &a);
        }
        for plays in [&a_plays, &b_plays, &c_plays] {
            assert_eq!(plays.count().unwrap(), 0);
        }
    }

    #[test]
    fn an_older_history_copy_loses_deleted_plays_and_recovers_lost_ones() {
        let directory = tempdir().unwrap();
        let (store, plays) = synced_profile(directory.path(), "a");
        for session in ["deleted", "lost"] {
            plays.record(session, "catalog", &track(), None).unwrap();
        }
        store.sync_collect().unwrap();
        plays.remove_entry("deleted").unwrap();
        store.sync_collect().unwrap();
        // The file as it was before the deletion, and short of one play.
        plays
            .lock_connection()
            .unwrap()
            .execute_batch(
                "DELETE FROM playback_history_deletions;
                 UPDATE playback_history SET session_id='deleted' WHERE session_id='lost';",
            )
            .unwrap();
        for _ in 0..3 {
            store.sync_collect().unwrap();
        }
        assert!(!plays.contains_session("deleted").unwrap());
        assert!(plays.contains_session("lost").unwrap());
        assert!(plays.deletion_recorded("deleted").unwrap());
    }

    #[test]
    fn a_failed_recovery_is_retried_and_an_unreadable_play_deletes_nothing() {
        use burrata_store::storage::device_sync::KIND_HISTORY;
        let directory = tempdir().unwrap();
        let (store, plays) = synced_profile(directory.path(), "a");
        for session in ["lost", "damaged"] {
            plays.record(session, "catalog", &track(), None).unwrap();
        }
        store.sync_collect().unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE sync_records SET payload='{}' WHERE kind=?1 AND key='damaged'",
                [KIND_HISTORY],
            )
            .unwrap();
        plays
            .lock_connection()
            .unwrap()
            .execute_batch(
                "DELETE FROM playback_history;
                 CREATE TEMP TRIGGER block BEFORE INSERT ON playback_history
                 BEGIN SELECT RAISE(ABORT,'busy'); END;",
            )
            .unwrap();
        store.sync_collect().unwrap();
        assert_eq!(plays.count().unwrap(), 0);
        plays
            .lock_connection()
            .unwrap()
            .execute_batch("DROP TRIGGER temp.block")
            .unwrap();
        // Nothing else changed: the failed pass must not have counted as compared.
        store.sync_collect().unwrap();
        assert!(plays.contains_session("lost").unwrap());
        for _ in 0..3 {
            assert_eq!(store.sync_collect().unwrap(), 0);
        }
        for session in ["lost", "damaged"] {
            assert!(store.sync_record(KIND_HISTORY, session).unwrap().is_some());
        }
    }

    #[test]
    fn recovery_leaves_out_plays_the_history_page_could_not_read() {
        use burrata_store::storage::device_sync::KIND_HISTORY;
        let directory = tempdir().unwrap();
        let (store, plays) = synced_profile(directory.path(), "a");
        for session in ["valid", "empty", "wrong"] {
            plays.record(session, "catalog", &track(), None).unwrap();
        }
        store.sync_collect().unwrap();
        for (session, broken) in [
            ("empty", "json_set(payload,'$.track',json('{}'))"),
            ("wrong", "json_set(payload,'$.track.title',5)"),
        ] {
            store
                .lock_connection()
                .unwrap()
                .execute(
                    &format!("UPDATE sync_records SET payload={broken} WHERE kind=?1 AND key=?2"),
                    params![KIND_HISTORY, session],
                )
                .unwrap();
        }
        plays
            .lock_connection()
            .unwrap()
            .execute("DELETE FROM playback_history", [])
            .unwrap();
        for _ in 0..3 {
            store.sync_collect().unwrap();
        }
        let page = plays.list(10, 0).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].session_id, "valid");
        for session in ["valid", "empty", "wrong"] {
            let (_, payload) = store.sync_record(KIND_HISTORY, session).unwrap().unwrap();
            assert!(payload["track"].is_object());
        }
    }

    #[test]
    fn restore_freeze_rejects_history_writes_and_thaws_on_abort() {
        let directory = tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("library.sqlite")).unwrap();
        let history = Arc::new(
            PlaybackHistory::open_with_barrier(
                &directory.path().join("history.sqlite"),
                store.library_write_barrier(),
            )
            .unwrap(),
        );
        let changes = history
            .with_backup_connection(|connection| {
                connection
                    .query_row("SELECT total_changes()", [], |row| row.get(0))
                    .map_err(|error| error.to_string())
            })
            .unwrap();
        let restore = store.try_restore_permit().unwrap();
        let frozen = history.freeze_for_restore(&restore, changes).unwrap();
        assert!(history
            .record("session-restore-test", "catalog", &track(), None)
            .is_err());
        drop(frozen);
        drop(restore);
        assert!(history
            .record("session-restore-test", "catalog", &track(), None)
            .unwrap());
    }

    fn imported_url_track(url: &str) -> Track {
        let hash = format!("{:x}", Sha256::digest(url.as_bytes()));
        Track {
            id: format!("import:{hash}"),
            provider: "import".into(),
            provider_id: hash,
            source_url: url.into(),
            artist: "Unknown artist".into(),
            title: url.into(),
            provenance: serde_json::json!({"importFormat":"m3u-url", "identity":"unverified playlist URL"}),
            ..Track::default()
        }
    }

    #[test]
    fn records_once_per_session_and_pages_and_clears() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap();
        assert!(history
            .record(
                "session-1",
                "youtube",
                &track(),
                Some(serde_json::json!({"index": 2}))
            )
            .unwrap());
        assert!(!history
            .record("session-1", "youtube", &track(), None)
            .unwrap());
        assert!(history
            .record("session-2", "local", &track(), None)
            .unwrap());
        assert_eq!(history.list(1, 1).unwrap().len(), 1);
        assert_eq!(history.list(10, 0).unwrap().len(), 2);
        assert_eq!(history.list(10, 0).unwrap()[0].chapter, None);
        history.clear().unwrap();
        assert!(history.list(10, 0).unwrap().is_empty());
    }

    #[test]
    fn removing_one_entry_leaves_the_other_plays() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        history.record("s1", "local", &track(), None).unwrap();
        history.record("s2", "local", &track(), None).unwrap();
        assert!(history.remove_entry("s1").unwrap());
        assert!(!history.remove_entry("s1").unwrap());
        let left = history.list(10, 0).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].session_id, "s2");
    }

    #[test]
    fn history_survives_reopen() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        PlaybackHistory::open(&path)
            .unwrap()
            .record("s", "local", &track(), None)
            .unwrap();
        assert_eq!(
            PlaybackHistory::open(&path)
                .unwrap()
                .list(10, 0)
                .unwrap()
                .len(),
            1
        );
    }

    fn save_fixture_asset(store: &Store, dir: &Path, track: &Track) -> std::path::PathBuf {
        save_named_asset(store, dir, track, "summary-asset")
    }

    fn save_named_asset(store: &Store, dir: &Path, track: &Track, id: &str) -> std::path::PathBuf {
        let audio_path = dir.join(format!("{id}.flac"));
        std::fs::write(&audio_path, b"fixture audio").unwrap();
        store
            .save_asset(&burrata_core::models::LocalAsset {
                id: id.into(),
                recording_id: String::new(),
                path: audio_path.to_string_lossy().into_owned(),
                hash: format!("fixture-hash-{id}"),
                source_codec: "flac".into(),
                final_codec: "flac".into(),
                source_bitrate: None,
                final_bitrate: None,
                sample_rate: None,
                channels: None,
                bit_depth: None,
                duration_seconds: None,
                size_bytes: None,
                bitrate_origin: None,
                processing: "fixture".into(),
                track: track.clone(),
            })
            .unwrap();
        audio_path
    }

    #[test]
    fn track_library_summary_counts_successful_sessions_not_playlist_occurrences() {
        let dir = tempdir().unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let track = Track {
            id: "catalog:summary-track".into(),
            provider: "catalog".into(),
            provider_id: "summary-track".into(),
            title: "Summary fixture".into(),
            artist: "Fixture artist".into(),
            ..Track::default()
        };
        let other = Track {
            id: "catalog:other-summary-track".into(),
            provider_id: "other-summary-track".into(),
            title: "Other fixture".into(),
            ..track.clone()
        };

        // A resume/retry in the same successful session is idempotent; a later
        // session is a separate play. The unrelated recording is not counted.
        assert!(history
            .record_at(
                "same-session",
                "local",
                &track,
                None,
                "2026-10-25T08:00:00Z"
            )
            .unwrap());
        assert!(!history
            .record_at(
                "same-session",
                "local",
                &track,
                None,
                "2026-10-25T08:05:00Z"
            )
            .unwrap());
        assert!(history
            .record_at(
                "later-session",
                "local",
                &track,
                None,
                "2026-10-27T09:00:00Z"
            )
            .unwrap());
        assert!(history
            .record_at(
                "other-session",
                "local",
                &other,
                None,
                "2026-10-27T10:00:00Z"
            )
            .unwrap());
        for index in 0..105 {
            let timestamp = (DateTime::parse_from_rfc3339("2026-10-27T08:00:00Z").unwrap()
                + chrono::Duration::seconds(index))
            .to_rfc3339();
            assert!(history
                .record_at(
                    &format!("extra-session-{index}"),
                    "local",
                    &track,
                    None,
                    &timestamp,
                )
                .unwrap());
        }

        let collection = store.create_collection("Summary fixture playlist").unwrap();
        store
            .append_playlist_entries(&collection.id, &[track.clone(), track.clone()])
            .unwrap();
        let audio_path = save_fixture_asset(&store, dir.path(), &track);

        let summary = history.track_library_summary(&store, &track.id).unwrap();
        assert_eq!(summary.track_id, track.id);
        assert_eq!(summary.play_count, 107);
        assert_eq!(summary.played_at.len(), 100);
        assert_eq!(summary.played_at[0], "2026-10-27T09:00:00Z");
        assert_eq!(summary.played_occurrences.len(), 100);
        assert_eq!(summary.played_occurrences[0].session_id, "later-session");
        assert_eq!(
            summary.played_occurrences[0].played_at,
            summary.played_at[0]
        );
        assert!(summary.played_at_has_more);
        assert_eq!(
            summary.playlists,
            vec![TrackPlaylistMembership {
                id: collection.id,
                name: "Summary fixture playlist".into(),
            }]
        );
        assert!(summary.in_library);
        assert!(summary.downloaded);

        // Missing files are not reported as downloaded even when an asset row
        // still exists.
        std::fs::remove_file(audio_path).unwrap();
        assert!(
            !history
                .track_library_summary(&store, &track.id)
                .unwrap()
                .downloaded
        );
    }

    #[test]
    fn track_summary_keeps_distinct_session_ids_for_duplicate_timestamps() {
        let dir = tempdir().unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let track = Track {
            id: "catalog:duplicate-time".into(),
            provider: "catalog".into(),
            provider_id: "duplicate-time".into(),
            title: "Duplicate time fixture".into(),
            ..Track::default()
        };
        let timestamp = "2026-10-27T09:00:00Z";
        history
            .record_at("occurrence-a", "local", &track, None, timestamp)
            .unwrap();
        history
            .record_at("occurrence-b", "local", &track, None, timestamp)
            .unwrap();

        let summary = history.track_library_summary(&store, &track.id).unwrap();
        assert_eq!(summary.play_count, 2);
        assert_eq!(
            summary.played_at,
            vec![timestamp.to_owned(), timestamp.to_owned()]
        );
        assert_eq!(summary.played_occurrences.len(), 2);
        assert_eq!(summary.played_occurrences[0].played_at, timestamp);
        assert_eq!(summary.played_occurrences[1].played_at, timestamp);
        assert_ne!(
            summary.played_occurrences[0].session_id,
            summary.played_occurrences[1].session_id
        );
        assert!(summary
            .played_occurrences
            .iter()
            .any(|item| item.session_id == "occurrence-a"));
        assert!(summary
            .played_occurrences
            .iter()
            .any(|item| item.session_id == "occurrence-b"));
    }

    #[test]
    fn archived_url_snapshot_enriches_without_changing_history_identity_or_chapter() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let url = "https://www.youtube.com/watch?v=History1234";
        let snapshot = imported_url_track(url);
        let chapter = serde_json::json!({"id":"chapter-3", "title":"Act III", "start":42.0});
        history
            .record(
                "history-session",
                "youtube",
                &snapshot,
                Some(chapter.clone()),
            )
            .unwrap();
        let mut repaired = snapshot.clone();
        repaired.artist = "Mercedes Sosa".into();
        repaired.title = "Alfonsina y el Mar".into();
        store.save_track(&repaired).unwrap();

        let enriched = history
            .get_enriched(&store, "history-session")
            .unwrap()
            .unwrap();
        assert_eq!(enriched.session_id, "history-session");
        assert_eq!(enriched.provider, "youtube");
        assert_eq!(enriched.track.id, snapshot.id);
        assert_eq!(enriched.track.source_url, url);
        assert_eq!(enriched.track.artist, "Mercedes Sosa");
        assert_eq!(enriched.track.title, "Alfonsina y el Mar");
        assert_eq!(enriched.chapter, Some(chapter));
        assert_eq!(history.list(10, 0).unwrap()[0].track.title, url);
    }

    #[test]
    fn history_search_filters_after_enrichment_and_before_pagination() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let url = "https://www.youtube.com/watch?v=History1234";
        let snapshot = imported_url_track(url);
        let mut repaired = snapshot.clone();
        repaired.artist = "Bebo Valdés".into();
        repaired.title = "Lágrimas Negras".into();
        store.save_track(&repaired).unwrap();
        history
            .record("target", "youtube", &snapshot, None)
            .unwrap();
        // These newer nonmatching items precede the target in the unfiltered history.
        history.record("newer-1", "local", &track(), None).unwrap();
        history.record("newer-2", "local", &track(), None).unwrap();

        let page = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    query: Some("valdés lágrimas".into()),
                    provider: Some("youtube".into()),
                    limit: 1,
                    ..PlaybackHistorySearchOptions::default()
                },
            )
            .unwrap();

        assert_eq!(page.total, 1);
        assert_eq!(page.items.len(), 1);
        assert!(!page.has_more);
        assert_eq!(page.items[0].session_id, "target");
        assert_eq!(page.items[0].track.title, "Lágrimas Negras");
    }

    #[test]
    fn text_search_matches_filtering_fully_enriched_history() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let snapshot = imported_url_track("https://example.invalid/placeholder");
        let mut current = snapshot.clone();
        current.title = "Catalog".into();
        current.artist = "Performer".into();
        store.save_track(&current).unwrap();
        current.title = "Edited".into();
        store.update_track(&current).unwrap();
        current.title = "Overridden".into();
        current.album = Some("Tagged".into());
        current.provenance["autotag"] = serde_json::json!({});
        let path = save_fixture_asset(&store, dir.path(), &current);
        history.record("url", "import", &snapshot, None).unwrap();
        let mut known = snapshot.clone();
        known.title = "Original".into();
        known.artist = "Artist".into();
        history
            .record(
                "known",
                "import",
                &known,
                Some(serde_json::json!({"title":"Interlude"})),
            )
            .unwrap();
        let mut radio = known.clone();
        radio.provider = "radio_song".into();
        radio.provenance = serde_json::json!({"stationName":"Harbor"});
        history.record("airing", "radio", &radio, None).unwrap();
        let mut deleted = track();
        deleted.title = "Original".into();
        deleted.local_availability = "available".into();
        deleted.local_path = Some(dir.path().join("gone.flac").to_string_lossy().into_owned());
        history
            .record("deleted", "catalog", &deleted, None)
            .unwrap();

        deleted.local_path = Some(path.to_string_lossy().into_owned());
        deleted.local_availability = "none".into();
        history.record("orphan", "catalog", &deleted, None).unwrap();

        for field in ["sourceOrder", "title", "artist"] {
            let options = PlaybackHistorySearchOptions {
                sort_field: Some(field.into()),
                limit: 500,
                ..Default::default()
            };
            // Reference path: hydrate every play in SQL order, then filter and page.
            let all = history.search(&store, options.clone()).unwrap().items;
            let url = &all
                .iter()
                .find(|row| row.session_id == "url")
                .unwrap()
                .track;
            assert_eq!(url.title, "Edited");
            assert_eq!(url.album.as_deref(), Some("Tagged"));
            assert_eq!(url.local_availability, "available");
            let originals = &["known", "airing", "deleted", "orphan"][..];
            for (query, sessions) in [
                ("", &["url", "known", "airing", "deleted", "orphan"][..]),
                ("edited PERFORMER", &["url"][..]),
                ("placeholder", &[][..]),
                ("unknown", &[][..]),
                ("tagged", &["url", "known"][..]),
                ("original", originals),
                ("harbor", &["airing"][..]),
                ("interlude", &["known"][..]),
                ("artist", originals),
            ] {
                for availability in [
                    None,
                    Some("all"),
                    Some("downloaded"),
                    Some("not-downloaded"),
                ] {
                    let matches = all
                        .iter()
                        .filter(|row| {
                            let available = row.session_id != "deleted";
                            assert_eq!(row.track.local_availability == "available", available);
                            sessions.contains(&row.session_id.as_str())
                                && match availability {
                                    Some("downloaded") => available,
                                    Some("not-downloaded") => !available,
                                    _ => true,
                                }
                        })
                        .collect::<Vec<_>>();
                    for offset in 0..=matches.len() as u32 {
                        let actual = history
                            .search(
                                &store,
                                PlaybackHistorySearchOptions {
                                    query: (!query.is_empty()).then(|| query.into()),
                                    availability: availability.map(str::to_owned),
                                    limit: 1,
                                    offset,
                                    ..options.clone()
                                },
                            )
                            .unwrap();
                        let expected = PlaybackHistoryPage {
                            items: matches
                                .iter()
                                .skip(offset as usize)
                                .take(1)
                                .map(|row| (**row).clone())
                                .collect(),
                            total: matches.len(),
                            has_more: offset as usize + 1 < matches.len(),
                        };
                        assert_eq!(
                            serde_json::to_value(actual).unwrap(),
                            serde_json::to_value(expected).unwrap(),
                            "{field} {query} {availability:?} {offset}"
                        );
                    }
                }
            }
        }
        // A missing file can still contribute tags, even when unavailable.
        std::fs::remove_file(path).unwrap();
        let missing = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    query: Some("tagged".into()),
                    availability: Some("not-downloaded".into()),
                    limit: 10,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(missing.total, 2);
        assert!(missing
            .items
            .iter()
            .all(|entry| entry.track.album.as_deref() == Some("Tagged")));

        // The complete radio snapshot shares the rejected placeholders' ID.
        let station = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    query: Some("harbor".into()),
                    limit: 10,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(station.total, 1);
        assert_eq!(station.items[0].session_id, "airing");
    }

    #[test]
    fn history_search_bounds_store_work_across_chunks() {
        use burrata_store::storage::history_counts;
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        for i in 0..260 {
            let mut current = track();
            current.id = format!("catalog:{i}");
            current.provider_id = i.to_string();
            current.title = format!("Song {i}");
            current.duration_seconds = Some(180.);
            current.provenance = serde_json::json!({});
            store.save_track(&current).unwrap();
            history
                .record(&i.to_string(), "catalog", &current, None)
                .unwrap();
            current.album = Some("Tagged".into());
            current.provenance["autotag"] = serde_json::json!({});
            let path = save_named_asset(&store, dir.path(), &current, &format!("asset-{i}"));
            std::fs::remove_file(path).unwrap();
        }
        let mut first = track();
        first.id = "catalog:0".into();
        first.provider_id = "0".into();
        first.title = "Song 0".into();
        history.record("repeat", "catalog", &first, None).unwrap();
        // Counts include the returned page's normal shared-file lookup.
        for (query, availability, total, counts) in [
            (Some("absent"), None, 0, (0, 0, 0)),
            (Some("absent"), Some("downloaded"), 0, (0, 0, 0)),
            // Text alone releases metadata after each chunk, including the repeated listing.
            (Some("tagged"), Some("all"), 261, (3, 264, 3)),
            (Some("tagged"), Some("not-downloaded"), 261, (3, 263, 3)),
            (None, Some("downloaded"), 0, (0, 260, 2)),
            (None, Some("not-downloaded"), 261, (3, 263, 3)),
        ] {
            history_counts::take();
            let page = history
                .search(
                    &store,
                    PlaybackHistorySearchOptions {
                        query: query.map(str::to_owned),
                        availability: availability.map(str::to_owned),
                        limit: 3,
                        offset: 255,
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(page.total, total);
            assert_eq!(page.items.len(), counts.0);
            assert_eq!(history_counts::take(), counts, "{query:?} {availability:?}");
        }
    }

    #[test]
    fn history_search_skips_malformed_asset_alongside_valid_tags() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        for id in ["broken", "valid"] {
            let snapshot = imported_url_track(&format!("https://example.invalid/{id}"));
            history.record(id, "import", &snapshot, None).unwrap();
            let mut current = snapshot;
            current.title = "Catalog".into();
            store.save_track(&current).unwrap();
            current.album = Some("Tagged".into());
            current.provenance["autotag"] = serde_json::json!({});
            save_named_asset(&store, dir.path(), &current, id);
        }
        store
            .lock_connection()
            .unwrap()
            .execute("UPDATE local_assets SET payload='{' WHERE id='broken'", [])
            .unwrap();
        for (query, expected) in [("catalog", 2), ("tagged", 1)] {
            let page = history
                .search(
                    &store,
                    PlaybackHistorySearchOptions {
                        query: Some(query.into()),
                        limit: 10,
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(page.total, expected);
            if expected == 1 {
                assert_eq!(page.items[0].session_id, "valid");
            }
        }
    }

    #[test]
    fn unfiltered_history_pages_preserve_total_and_stable_tie_order() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let played_at = "2026-10-27T12:00:00Z";
        for index in 0..4 {
            let mut value = track();
            value.id = format!("history-page-{index}");
            value.title = format!("History page {index}");
            history
                .record_at(
                    &format!("history-page-session-{index}"),
                    "local",
                    &value,
                    None,
                    played_at,
                )
                .unwrap();
        }

        let first = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    offset: 1,
                    limit: 2,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(first.total, 4);
        assert!(first.has_more);
        assert_eq!(
            first
                .items
                .iter()
                .map(|entry| entry.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["history-page-session-2", "history-page-session-1"]
        );

        let last = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    offset: 3,
                    limit: 2,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(last.total, 4);
        assert!(!last.has_more);
        assert_eq!(last.items.len(), 1);
        assert_eq!(last.items[0].session_id, "history-page-session-0");
    }

    #[test]
    fn history_download_filter_uses_current_files_before_counting_and_paging() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        for (index, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
            let path = dir.path().join(format!("{name}.flac"));
            if index % 2 == 1 {
                std::fs::write(&path, b"local fixture").unwrap();
            }
            let mut value = track();
            value.id = name.into();
            value.title = name.into();
            value.local_path = Some(path.to_string_lossy().into_owned());
            // Old snapshots may claim available even after a file is removed.
            value.local_availability = "available".into();
            history.record(name, "local", &value, None).unwrap();
        }
        let page = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    availability: Some("downloaded".into()),
                    sort_field: Some("title".into()),
                    direction: Some("asc".into()),
                    offset: 1,
                    limit: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(page.total, 2);
        assert!(!page.has_more);
        assert_eq!(page.items[0].track.title, "D");
        let missing = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    availability: Some("not-downloaded".into()),
                    limit: 100,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(missing.total, 2);
        assert!(missing
            .items
            .iter()
            .all(|entry| entry.track.local_availability != "available"));
        assert!(history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    availability: Some("invalid".into()),
                    ..Default::default()
                }
            )
            .is_err());
    }

    #[test]
    fn history_duration_bounds_and_sort_apply_before_page_window_and_use_chapter_length() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let mut long = track();
        long.id = "long".into();
        long.title = "Zulu".into();
        long.duration_seconds = Some(180.0);
        history.record("long", "local", &long, None).unwrap();

        let mut short = track();
        short.id = "short".into();
        short.title = "Alpha".into();
        short.duration_seconds = Some(120.0);
        history.record("short", "local", &short, None).unwrap();

        let mut chapter = track();
        chapter.id = "chapter".into();
        chapter.title = "Beta".into();
        chapter.duration_seconds = Some(360.0);
        chapter.playback_range = Some(PlaybackRange {
            parent_track_id: "mix".into(),
            chapter_id: "beta".into(),
            source_url: "https://example.test/mix".into(),
            start_time: 30.0,
            end_time: 60.0,
            parent_title: "Long mix".into(),
            parent_duration_seconds: Some(600.0),
        });
        history
            .record("chapter", "youtube", &chapter, None)
            .unwrap();

        let page = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    min_duration_seconds: Some(60.0),
                    max_duration_seconds: Some(240.0),
                    sort_field: Some("title".into()),
                    direction: Some("asc".into()),
                    limit: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(page.total, 2);
        assert!(page.has_more);
        assert_eq!(page.items[0].session_id, "short");

        let next = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    min_duration_seconds: Some(60.0),
                    max_duration_seconds: Some(240.0),
                    sort_field: Some("title".into()),
                    direction: Some("asc".into()),
                    limit: 1,
                    offset: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(next.items[0].session_id, "long");

        let descending = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    sort_field: Some("title".into()),
                    direction: Some("desc".into()),
                    limit: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(descending.items[0].session_id, "long");
    }

    #[test]
    fn new_history_records_are_enriched_before_persistence() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let url = "https://www.youtube.com/watch?v=History1234";
        let snapshot = imported_url_track(url);
        let mut repaired = snapshot.clone();
        repaired.artist = "Cesária Évora".into();
        repaired.title = "Sodade".into();
        store.save_track(&repaired).unwrap();

        assert!(history
            .record_enriched(&store, "new-session", "youtube", &snapshot, None)
            .unwrap());
        let saved = history.list(10, 0).unwrap().remove(0);
        assert_eq!(saved.track.id, snapshot.id);
        assert_eq!(saved.track.artist, "Cesária Évora");
        assert_eq!(saved.track.title, "Sodade");
    }

    #[test]
    fn recording_a_cached_search_result_keeps_it_out_of_the_library() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap();
        let store = crate::open_test_store(std::path::Path::new(":memory:")).unwrap();
        let mut search_result = track();
        search_result.id = "youtube:search-result".into();
        search_result.provider = "youtube".into();
        search_result.provider_id = "search-result".into();

        // This is the cache-then-history sequence used by record_playback for
        // a result that has not otherwise been persisted.
        assert!(store.get_track(&search_result.id).unwrap().is_none());
        store.cache_track(&search_result).unwrap();
        assert!(history
            .record_enriched(
                &store,
                "search-result-session",
                "youtube",
                &search_result,
                None,
            )
            .unwrap());

        assert!(store.get_track(&search_result.id).unwrap().is_some());
        assert_eq!(history.list(10, 0).unwrap().len(), 1);
        assert!(store.list_tracks("library", None).unwrap().is_empty());
        assert_eq!(
            store
                .search_library_tracks(&["Search".into()], 10, 0)
                .unwrap()
                .1,
            0
        );
    }

    #[test]
    fn opted_in_playlist_capture_is_independent_of_history_and_target_failures() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        let station = burrata_providers::radio::get_radio_stations_saved(&store)
            .unwrap()
            .remove(0);
        let metadata: RadioTrackMetadata = serde_json::from_value(serde_json::json!({
            "stationId":station.id,"artist":"Fixture performer","title":"Fixture song",
            "sourceUrl":"","metadataConfidence":"station metadata"
        }))
        .unwrap();
        let capture =
            burrata_providers::radio::set_radio_playlist_option(&store, &station.id, true, None)
                .unwrap();
        set_include_radio_songs_in_history(&store, false).unwrap();
        assert!(!history
            .record_radio_occurrence(
                &store,
                "session",
                "one",
                "2026-10-21T06:00:00Z",
                &station,
                &metadata
            )
            .unwrap());
        assert!(history.list(10, 0).unwrap().is_empty());
        let target = capture.collection_id.unwrap();
        assert_eq!(
            store
                .list_collections()
                .unwrap()
                .into_iter()
                .find(|c| c.id == target)
                .unwrap()
                .track_count,
            1
        );
        store.delete_collection(&target).unwrap();
        set_include_radio_songs_in_history(&store, true).unwrap();
        assert!(history
            .record_radio_occurrence(
                &store,
                "session",
                "two",
                "2026-10-21T06:01:00Z",
                &station,
                &metadata
            )
            .unwrap());
        assert_eq!(history.list(10, 0).unwrap().len(), 1);
    }

    #[test]
    fn radio_song_history_obeys_default_on_setting_and_dedupes_per_occurrence() {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        assert!(include_radio_songs_in_history(&store).unwrap());
        let station = RadioStation {
            id: "station-1".into(),
            name: "Example FM".into(),
            stream_url: "https://radio.example/live".into(),
            source_url: "https://radio.example/about".into(),
            provider: Some("internet_radio".into()),
            country: None,
            tags: None,
            homepage_url: Some("https://radio.example/".into()),
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: true,
        };
        let metadata = RadioTrackMetadata {
            identifiers: None,
            station_id: station.id.clone(),
            artist: "Cesária Évora".into(),
            title: "Sodade".into(),
            album: Some("Miss Perfumado".into()),
            year: Some("1992".into()),
            artwork_url: Some("https://is1-ssl.mzstatic.com/recognized-cover.jpg".into()),
            source_url: station.stream_url.clone(),
            observed_at: Some("2026-10-14T10:00:00Z".into()),
            metadata_confidence: "station-reported metadata".into(),
        };
        let listened_at = "2026-10-14T10:03:00Z";

        set_include_radio_songs_in_history(&store, false).unwrap();
        assert!(!history
            .record_radio_occurrence(
                &store,
                "listen-session",
                "transition-1",
                listened_at,
                &station,
                &metadata,
            )
            .unwrap());
        assert!(history.list(10, 0).unwrap().is_empty());
        set_include_radio_songs_in_history(&store, true).unwrap();

        assert!(history
            .record_radio_occurrence(
                &store,
                "listen-session",
                "transition-1",
                listened_at,
                &station,
                &metadata,
            )
            .unwrap());
        assert!(!history
            .record_radio_occurrence(
                &store,
                "listen-session",
                "transition-1",
                listened_at,
                &station,
                &metadata,
            )
            .unwrap());
        assert!(history
            .record_radio_occurrence(
                &store,
                "listen-session",
                "transition-2",
                "2026-10-14T10:20:00Z",
                &station,
                &metadata,
            )
            .unwrap());

        let items = history.list(10, 0).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].provider, "radio");
        assert_eq!(items[0].played_at, "2026-10-14T10:20:00+00:00");
        assert_eq!(items[0].track.id, items[1].track.id);
        assert_eq!(items[0].track.source_url, "");
        assert_eq!(items[0].track.artwork_url, metadata.artwork_url);
        assert_eq!(items[0].track.provenance["radioStationName"], "Example FM");
        assert_eq!(
            items[0].track.provenance["radioObservedAt"],
            "2026-10-14T10:00:00Z"
        );
        assert_eq!(
            items[0].track.provenance["radioStationUrl"],
            "https://radio.example/"
        );
        let station_page = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    station_id: Some("station-1".into()),
                    ..PlaybackHistorySearchOptions::default()
                },
            )
            .unwrap();
        assert_eq!(station_page.total, 2);
        let mut sparse = items[0].clone();
        sparse.track.album = None;
        assert!(enrich_entry(&store, sparse).unwrap().track.album.is_none());
        let non_radio_page = history
            .search(
                &store,
                PlaybackHistorySearchOptions {
                    provider: Some("non-radio".into()),
                    ..PlaybackHistorySearchOptions::default()
                },
            )
            .unwrap();
        assert_eq!(non_radio_page.total, 0);
    }

    fn dedupe_station(id: &str) -> RadioStation {
        RadioStation {
            id: id.into(),
            name: format!("Station {id}"),
            stream_url: format!("https://radio.example/{id}"),
            source_url: "https://radio.example/about".into(),
            provider: Some("internet_radio".into()),
            country: None,
            tags: None,
            homepage_url: None,
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: true,
        }
    }

    fn dedupe_metadata(station: &RadioStation, artist: &str, title: &str) -> RadioTrackMetadata {
        RadioTrackMetadata {
            identifiers: None,
            station_id: station.id.clone(),
            artist: artist.into(),
            title: title.into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: station.stream_url.clone(),
            observed_at: None,
            metadata_confidence: "station-reported metadata".into(),
        }
    }

    fn dedupe_fixture() -> (tempfile::TempDir, PlaybackHistory, Store) {
        let dir = tempdir().unwrap();
        let history = PlaybackHistory::open(&dir.path().join("history.sqlite")).unwrap();
        let store = crate::open_test_store(&dir.path().join("library.sqlite")).unwrap();
        (dir, history, store)
    }

    fn record_radio(
        history: &PlaybackHistory,
        store: &Store,
        key: &str,
        at: &str,
        station: &RadioStation,
        artist: &str,
        title: &str,
    ) {
        history
            .record_radio_occurrence(
                store,
                "listen",
                key,
                at,
                station,
                &dedupe_metadata(station, artist, title),
            )
            .unwrap();
    }

    #[test]
    fn radio_airing_written_twice_within_window_is_one_row() {
        let (_dir, history, store) = dedupe_fixture();
        let station = dedupe_station("s1");
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:00Z",
            &station,
            "Teodor Wolgers",
            "Abandoned Places",
        );
        // Generation bump with a new occurrence key and different casing.
        record_radio(
            &history,
            &store,
            "2:1",
            "2026-12-05T10:00:30Z",
            &station,
            "teodor  wolgers",
            "ABANDONED PLACES",
        );
        assert_eq!(history.list(10, 0).unwrap().len(), 1);
    }

    #[test]
    fn radio_song_heard_again_after_the_window_is_a_new_row() {
        let (_dir, history, store) = dedupe_fixture();
        let station = dedupe_station("s1");
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:00Z",
            &station,
            "Artist",
            "Song",
        );
        record_radio(
            &history,
            &store,
            "1:2",
            "2026-12-05T10:20:00Z",
            &station,
            "Artist",
            "Song",
        );
        assert_eq!(history.list(10, 0).unwrap().len(), 2);
    }

    #[test]
    fn radio_a_b_a_within_window_stays_three_rows() {
        let (_dir, history, store) = dedupe_fixture();
        let station = dedupe_station("s1");
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:00Z",
            &station,
            "Artist A",
            "Song A",
        );
        record_radio(
            &history,
            &store,
            "1:2",
            "2026-12-05T10:01:00Z",
            &station,
            "Artist B",
            "Song B",
        );
        record_radio(
            &history,
            &store,
            "1:3",
            "2026-12-05T10:02:00Z",
            &station,
            "Artist A",
            "Song A",
        );
        assert_eq!(history.list(10, 0).unwrap().len(), 3);
    }

    #[test]
    fn radio_same_song_on_different_stations_is_separate() {
        let (_dir, history, store) = dedupe_fixture();
        let first = dedupe_station("s1");
        let second = dedupe_station("s2");
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:00Z",
            &first,
            "Artist",
            "Song",
        );
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:10Z",
            &second,
            "Artist",
            "Song",
        );
        assert_eq!(history.list(10, 0).unwrap().len(), 2);
    }

    #[test]
    fn radio_alternate_credit_swap_is_the_same_airing() {
        let (_dir, history, store) = dedupe_fixture();
        let station = dedupe_station("s1");
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:00Z",
            &station,
            "Main Artist",
            "Song",
        );
        record_radio(
            &history,
            &store,
            "1:2",
            "2026-12-05T10:01:30Z",
            &station,
            "Main Artist feat. Guest",
            "Song",
        );
        record_radio(
            &history,
            &store,
            "1:3",
            "2026-12-05T10:02:30Z",
            &station,
            "Unrelated Band",
            "Song",
        );
        assert_eq!(history.list(10, 0).unwrap().len(), 2);
    }

    #[test]
    fn manual_radio_history_preserves_accidentals_with_the_same_airing_key() {
        let (_dir, history, store) = dedupe_fixture();
        let station = dedupe_station("s1");
        for title in ["Prelude in C Major", "Prelude in C# Major"] {
            let song = dedupe_metadata(&station, "Artist", title);
            let key = PlaybackHistory::manual_radio_occurrence_key(&station.id, &song, Some("a"));
            assert!(history
                .record_radio_occurrence(
                    &store,
                    "listen",
                    &key,
                    "2026-12-05T10:00:00Z",
                    &station,
                    &song
                )
                .unwrap());
        }
        let entries = history.list(10, 0).unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            let track = &entry.track;
            for summary in [
                history.track_library_summary(&store, &track.id).unwrap(),
                history
                    .track_library_summary_for_song(
                        &store,
                        "radio:s1",
                        Some(&track.artist),
                        Some(&track.title),
                    )
                    .unwrap(),
            ] {
                assert_eq!(summary.played_occurrences.len(), 1);
                assert_eq!(summary.played_occurrences[0].session_id, entry.session_id);
            }
        }
    }

    #[test]
    fn manual_identify_of_the_current_airing_adds_no_row() {
        let (_dir, history, store) = dedupe_fixture();
        let station = dedupe_station("s1");
        let metadata = dedupe_metadata(&station, "Artist", "Song");
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:00Z",
            &station,
            "Artist",
            "Song",
        );
        let key =
            PlaybackHistory::manual_radio_occurrence_key(&station.id, &metadata, Some("airing-1"));
        assert_eq!(
            key,
            PlaybackHistory::manual_radio_occurrence_key(&station.id, &metadata, Some("airing-1"))
        );
        history
            .record_radio_occurrence(
                &store,
                "listen",
                &key,
                "2026-12-05T10:02:00Z",
                &station,
                &metadata,
            )
            .unwrap();
        assert_eq!(history.list(10, 0).unwrap().len(), 1);
    }

    #[test]
    fn plays_for_a_station_track_never_collide_across_songs() {
        let (_dir, history, store) = dedupe_fixture();
        let station = dedupe_station("global");
        // Legacy rows shared the station track id for every song.
        for (session, at, artist, title) in [
            (
                "legacy-a",
                "2026-10-13T23:08:14Z",
                "Yta Jourias",
                "Adome Nyueto",
            ),
            (
                "legacy-b",
                "2026-11-17T10:00:00Z",
                "Teodor Wolgers",
                "Abandoned Places",
            ),
        ] {
            let mut track = radio_song_track(&station, &dedupe_metadata(&station, artist, title));
            track.id = "radio:global".into();
            track.provider = "radio".into();
            track.provider_id = "global".into();
            history
                .record_at(session, "radio", &track, None, at)
                .unwrap();
        }
        record_radio(
            &history,
            &store,
            "1:1",
            "2026-12-05T10:00:00Z",
            &station,
            "Teodor Wolgers",
            "Abandoned Places",
        );

        let for_station = history
            .track_library_summary_for_song(
                &store,
                "radio:global",
                Some("Teodor Wolgers"),
                Some("Abandoned Places"),
            )
            .unwrap();
        assert_eq!(for_station.track_id, "radio:global");
        assert_eq!(for_station.play_count, 2);
        assert!(for_station
            .played_at
            .iter()
            .all(|at| !at.starts_with("2026-10-13")));

        // Without a song, a station track has no plays of its own.
        assert_eq!(
            history
                .track_library_summary(&store, "radio:global")
                .unwrap()
                .play_count,
            0
        );

        // The canonical song id also finds its legacy rows by artist and title.
        let song = radio_song_track(
            &station,
            &dedupe_metadata(&station, "Teodor Wolgers", "Abandoned Places"),
        );
        assert_eq!(
            history
                .track_library_summary(&store, &song.id)
                .unwrap()
                .play_count,
            2
        );
    }
}

/// Play history as a device-sync record kind: one record per session id.
pub struct HistorySync(pub Arc<PlaybackHistory>);

impl burrata_store::storage::device_sync::SyncDomain for HistorySync {
    fn watch_writes(&self, wake: Arc<dyn Fn(bool) + Send + Sync>) -> Result<(), String> {
        self.0.lock_connection()?.update_hook(Some(
            move |_: rusqlite::hooks::Action, _: &str, _: &str, _: i64| wake(false),
        ));
        Ok(())
    }
    fn kind(&self) -> &'static str {
        burrata_store::storage::device_sync::KIND_HISTORY
    }
    fn category(&self) -> &'static str {
        burrata_store::storage::device_sync::CATEGORY_HISTORY
    }
    fn snapshot(&self) -> Result<Vec<(String, Value)>, String> {
        self.0.sync_export()
    }
    fn revision(&self) -> Option<(u64, i64)> {
        self.0.mirror_revision().ok()
    }
    fn deletion_recorded(&self, key: &str) -> Result<Option<bool>, String> {
        self.0.deletion_recorded(key).map(Some)
    }
    fn restore(&self, records: &[(String, Value)]) -> Result<usize, String> {
        self.0.restore_plays(records)
    }
    fn apply(&self, key: &str, deleted: bool, payload: &Value) -> Result<(), String> {
        self.0.sync_apply(key, deleted, payload)
    }
}

#[cfg(test)]
#[path = "listening_sort_tests.rs"]
mod listening_sort_tests;
