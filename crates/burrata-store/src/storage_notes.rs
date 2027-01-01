//! User notes attached to artists, albums, tracks, playlists and playlist
//! entries. One note per target (upsert). The body is a small markdown subset
//! that the UI renders safely; the store keeps it as plain text.
//!
//! Target keys are opaque canonical strings computed by the caller:
//! - `artist`: `mb:<MusicBrainz artist uuid>` when known, else `name:<normalized>`
//! - `album`: `mb:<MusicBrainz release-group uuid>` when known, else
//!   `album:<artist>|<album>`. Name keys keep working; `note_key_aliases` lets a
//!   track that only knows the name find a note stored under the MusicBrainz key.
//! - `track`: the recording identity (`recordings.id`), shared across sources;
//!   or `version:<listing id>` for a note bound to one source version only
//! - `playlist`: the collection id
//! - `playlist_entry`: `<collection id>/<occurrence id>`; the occurrence id
//!   survives reorders and disappears with the entry.
//! - `work`: the classical work key (`<composer key>|<catalogue or work id>`)
//!   the Composers page groups recordings under.
//! - `work_recording`: `<work key>` + `\u{1f}` + the recording grouping key
//!   (album plus performers) of one recording of that work. Movements are
//!   ordinary `track` notes.
//!
//! The table is additive schema created on open; it does not change
//! `user_version`.
use super::*;

pub const MAX_NOTE_BODY_CHARS: usize = 8000;
const MAX_NOTE_KEY_CHARS: usize = 600;

pub const NOTE_KINDS: [&str; 7] = [
    "artist",
    "album",
    "track",
    "playlist",
    "playlist_entry",
    "work",
    "work_recording",
];

const NOTES_TABLE_SQL: &str = "notes(
            id TEXT PRIMARY KEY,
            target_kind TEXT NOT NULL CHECK(target_kind IN ('artist','album','track','playlist','playlist_entry','work','work_recording')),
            target_key TEXT NOT NULL,
            target_label TEXT NOT NULL DEFAULT '',
            body TEXT NOT NULL,
            position_seconds REAL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE(target_kind,target_key)
         )";

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub target_kind: String,
    pub target_key: String,
    /// Display name of the target when the note was written (for lists).
    pub target_label: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_seconds: Option<f64>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub conflict_count: usize,
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotePage {
    pub items: Vec<Note>,
    pub total: u64,
}

pub fn is_note_kind(kind: &str) -> bool {
    NOTE_KINDS.contains(&kind)
}

/// Key of a playlist-entry note.
pub fn entry_note_key(playlist_id: &str, occurrence_id: &str) -> String {
    format!("{playlist_id}/{occurrence_id}")
}

/// The primary credited artist: text before a featuring/collaboration marker.
pub fn primary_artist(credit: &str) -> String {
    let lower = credit.to_lowercase();
    let mut end = credit.len();
    for marker in [
        " feat.",
        " feat ",
        " ft.",
        " ft ",
        " featuring ",
        " with ",
        " vs ",
        " vs. ",
        " x ",
        ",",
        ";",
        "(feat",
        "[feat",
    ] {
        if let Some(index) = lower.find(marker) {
            end = end.min(index);
        }
    }
    credit
        .get(..end)
        .unwrap_or(credit)
        .trim()
        .trim_end_matches(['(', '['])
        .trim()
        .to_owned()
}

pub fn artist_key(name: &str) -> Option<String> {
    let key = burrata_core::matching::normalize_single_artist_name(&primary_artist(name));
    (!key.is_empty()).then(|| format!("name:{key}"))
}

pub fn album_key(artist: &str, album: &str) -> Option<String> {
    let album = burrata_core::matching::normalize(album);
    if album.is_empty() {
        return None;
    }
    let artist = burrata_core::matching::normalize_single_artist_name(&primary_artist(artist));
    Some(format!("album:{artist}|{album}"))
}

/// Key prefix of a track note bound to one source version (a listing id).
pub const VERSION_KEY_PREFIX: &str = "version:";

/// Key of a "this version only" track note.
pub fn version_note_key(track_id: &str) -> String {
    format!("{VERSION_KEY_PREFIX}{track_id}")
}

pub fn is_version_key(key: &str) -> bool {
    key.strip_prefix(VERSION_KEY_PREFIX)
        .is_some_and(|rest| !rest.is_empty())
}

fn mb_uuid(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
        .map(|id| id.to_ascii_lowercase())
}

/// `mb:<uuid>` of the track's primary artist, when a credit row that carries a
/// MusicBrainz artist id names that artist. `sources` are the credit arrays a
/// track carries (`catalog.artists`, `remoteCatalog.artistRefs`,
/// `artistCredits`). Rows from other providers (non-UUID ids) never match.
pub fn mb_artist_key(artist: &str, sources: &[&serde_json::Value]) -> Option<String> {
    let wanted = burrata_core::matching::normalize_single_artist_name(&primary_artist(artist));
    if wanted.is_empty() {
        return None;
    }
    for source in sources {
        for row in source.as_array().into_iter().flatten().take(32) {
            let Some(id) = mb_uuid(&row["id"]).or_else(|| mb_uuid(&row["artist"]["id"])) else {
                continue;
            };
            let names = [row["name"].as_str(), row["creditedAs"].as_str()];
            if names.into_iter().flatten().any(|name| {
                burrata_core::matching::normalize_single_artist_name(&primary_artist(name))
                    == wanted
            }) {
                return Some(format!("mb:{id}"));
            }
        }
    }
    None
}

/// `mb:<uuid>` of the track's MusicBrainz release group, from its provenance.
pub fn mb_album_key(provenance: &serde_json::Value) -> Option<String> {
    mb_uuid(&provenance["musicbrainzReleaseGroupId"])
        .or_else(|| mb_uuid(&provenance["releaseGroupId"]))
        .map(|id| format!("mb:{id}"))
}

/// MusicBrainz artist key of a full track metadata/provenance pair.
pub fn mb_artist_key_for(artist: &str, provenance: &serde_json::Value) -> Option<String> {
    mb_artist_key(
        artist,
        &[
            &provenance["catalog"]["artists"],
            &provenance["remoteCatalog"]["artistRefs"],
            &provenance["artistCredits"],
        ],
    )
}

fn split_entry_key(key: &str) -> Option<(&str, &str)> {
    key.rsplit_once('/')
        .filter(|(playlist, occurrence)| !playlist.is_empty() && !occurrence.is_empty())
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    // Profiles created before the work kinds carry a narrower CHECK. Copy the
    // rows into the wider table in one transaction; no note is dropped.
    let existing: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='notes'",
            [],
            |row| row.get(0),
        )
        .ok();
    if existing.is_some_and(|sql| !sql.contains("'work_recording'")) {
        conn.execute_batch(&format!(
            "BEGIN;
             ALTER TABLE notes RENAME TO notes_before_work_kinds;
             CREATE TABLE {NOTES_TABLE_SQL};
             INSERT INTO notes(id,target_kind,target_key,target_label,body,position_seconds,created_at,updated_at)
               SELECT id,target_kind,target_key,target_label,body,position_seconds,created_at,updated_at
               FROM notes_before_work_kinds;
             DROP TABLE notes_before_work_kinds;
             COMMIT;"
        ))
        .map_err(err)?;
    }
    conn.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {NOTES_TABLE_SQL};
         CREATE INDEX IF NOT EXISTS notes_updated ON notes(updated_at);
         CREATE TABLE IF NOT EXISTS note_key_aliases(
            target_kind TEXT NOT NULL,
            alias_key TEXT NOT NULL,
            canonical_key TEXT NOT NULL,
            PRIMARY KEY(target_kind,alias_key,canonical_key)
         );"
    ))
    .map_err(err)
}

const NOTE_COLUMNS: &str =
    "id,target_kind,target_key,target_label,body,position_seconds,created_at,updated_at,
    (SELECT COUNT(*) FROM sync_text_versions WHERE domain='note' AND local_key=target_kind||'|'||target_key)";

fn note_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    Ok(Note {
        conflict_count: row.get(8)?,
        id: row.get(0)?,
        target_kind: row.get(1)?,
        target_key: row.get(2)?,
        target_label: row.get(3)?,
        body: row.get(4)?,
        position_seconds: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn clean_body(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect::<String>()
        .trim()
        .to_owned()
}

fn validate_target(kind: &str, key: &str) -> Result<()> {
    if !is_note_kind(kind) {
        return Err(format!("Unknown note target kind: {kind}"));
    }
    if key.is_empty() || key.chars().count() > MAX_NOTE_KEY_CHARS {
        return Err("Note target is invalid".into());
    }
    if kind == "playlist_entry" && split_entry_key(key).is_none() {
        return Err("Playlist entry note target must be playlistId/entryId".into());
    }
    Ok(())
}

fn entry_exists(conn: &Connection, key: &str) -> Result<bool> {
    let Some((playlist, occurrence)) = split_entry_key(key) else {
        return Ok(false);
    };
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM playlist_ordered_entries WHERE collection_id=?1 AND occurrence_id=?2)",
        params![playlist, occurrence],
        |row| row.get(0),
    )
    .map_err(err)
}

/// Deletes entry notes whose playlist entry no longer exists.
fn prune_orphan_entry_notes(conn: &Connection) -> Result<usize> {
    let mut statement = conn
        .prepare("SELECT id,target_key FROM notes WHERE target_kind='playlist_entry'")
        .map_err(err)?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(err)?;
    drop(statement);
    let mut removed = 0;
    for (id, key) in rows {
        if !entry_exists(conn, &key)? {
            removed += conn
                .execute("DELETE FROM notes WHERE id=?1", [id])
                .map_err(err)?;
        }
    }
    Ok(removed)
}

/// True when a non-empty query has nothing left after folding (for example a lone combining accent).
pub(super) fn folds_to_nothing(query: &str) -> bool {
    burrata_core::text_fold::search_fold(&query.chars().take(200).collect::<String>())
        .trim()
        .is_empty()
}

pub(super) fn like_pattern(query: &str) -> String {
    let mut pattern = String::from("%");
    for c in burrata_core::text_fold::search_fold(query).chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

impl Store {
    /// Creates or replaces the single note of a target. An empty body is
    /// rejected; use `delete_note` to remove a note.
    pub fn set_note(
        &self,
        kind: &str,
        key: &str,
        label: &str,
        body: &str,
        position_seconds: Option<f64>,
    ) -> Result<Note> {
        if kind == "playlist_entry" {
            if let Some((pid, _)) = split_entry_key(key) {
                self.before_playlist_edit(pid)?;
            }
        } else if kind == "playlist" {
            self.before_playlist_edit(key)?;
        }
        validate_target(kind, key)?;
        let body = clean_body(body);
        if body.chars().count() > MAX_NOTE_BODY_CHARS {
            return Err("Note exceeds 8,000 characters. Shorten it before saving.".into());
        }
        let label: String = label
            .chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect::<String>()
            .trim()
            .to_owned();
        if body.is_empty() {
            return Err("Note text cannot be empty".into());
        }
        let position_seconds = match position_seconds {
            None => None,
            Some(_) if kind != "track" => {
                return Err("Only track notes can have a time position".into())
            }
            Some(value) if value.is_finite() && value >= 0.0 => Some((value * 10.0).round() / 10.0),
            Some(_) => return Err("Note position must be a finite, non-negative time".into()),
        };
        let now = chrono::Utc::now().to_rfc3339();
        let conn = self.lock_connection()?;
        if kind == "playlist_entry" && !entry_exists(&conn, key)? {
            return Err("Playlist entry no longer exists".into());
        }
        if kind == "playlist" {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1 AND deleted_at IS NULL)",
                    [key],
                    |row| row.get(0),
                )
                .map_err(err)?;
            if !exists {
                return Err("Playlist not found".into());
            }
        }
        prune_orphan_entry_notes(&conn)?;
        conn.execute(
            "INSERT INTO notes(id,target_kind,target_key,target_label,body,position_seconds,created_at,updated_at)
             VALUES(?1,?2,?3,?7,?4,?5,?6,?6)
             ON CONFLICT(target_kind,target_key) DO UPDATE SET
               target_label=CASE WHEN excluded.target_label='' THEN target_label ELSE excluded.target_label END,
               body=excluded.body,position_seconds=excluded.position_seconds,updated_at=excluded.updated_at",
            params![uuid::Uuid::new_v4().to_string(), kind, key, body, position_seconds, now, label],
        )
        .map_err(err)?;
        conn.query_row(
            &format!("SELECT {NOTE_COLUMNS} FROM notes WHERE target_kind=?1 AND target_key=?2"),
            params![kind, key],
            note_from_row,
        )
        .map_err(err)
    }

    /// Remembers that name key `alias_key` names the same artist/album as the
    /// MusicBrainz key `canonical_key`, so a track that only knows the name
    /// still finds a note stored under the MusicBrainz key.
    pub fn add_note_key_alias(
        &self,
        kind: &str,
        alias_key: &str,
        canonical_key: &str,
    ) -> Result<()> {
        if !matches!(kind, "artist" | "album") || alias_key == canonical_key {
            return Ok(());
        }
        let conn = self.lock_connection()?;
        conn.execute(
            "INSERT OR IGNORE INTO note_key_aliases(target_kind,alias_key,canonical_key) VALUES(?1,?2,?3)",
            params![kind, alias_key, canonical_key],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Canonical keys recorded for a name key.
    pub fn note_key_aliases(&self, kind: &str, alias_key: &str) -> Result<Vec<String>> {
        let conn = self.lock_connection()?;
        let mut statement = conn
            .prepare("SELECT canonical_key FROM note_key_aliases WHERE target_kind=?1 AND alias_key=?2 ORDER BY canonical_key")
            .map_err(err)?;
        let rows = statement
            .query_map(params![kind, alias_key], |row| row.get::<_, String>(0))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(rows)
    }

    /// One page is one full text. Resolve the live ID first so that callers
    /// cannot use an arbitrary archive key to read a deleted record.
    pub fn conflict_version(&self, domain: &str, id: &str, index: u32) -> Result<Option<String>> {
        let lookup = match domain {
            "note" => "SELECT target_kind||'|'||target_key FROM notes WHERE id=?2",
            "bookmark" => "SELECT id FROM track_bookmarks WHERE id=?2",
            _ => return Err("Unknown archive domain".into()),
        };
        self.lock_read_connection()?.query_row(
            &format!("SELECT content FROM sync_text_versions WHERE domain=?1 AND local_key=({lookup})
                      ORDER BY content LIMIT 1 OFFSET ?3"),params![domain,id,index],|r|r.get(0)
        ).optional().map_err(err)
    }

    pub fn get_note(&self, kind: &str, key: &str) -> Result<Option<Note>> {
        let conn = self.lock_connection()?;
        if kind == "playlist_entry" && !entry_exists(&conn, key)? {
            return Ok(None);
        }
        conn.query_row(
            &format!("SELECT {NOTE_COLUMNS} FROM notes WHERE target_kind=?1 AND target_key=?2"),
            params![kind, key],
            note_from_row,
        )
        .optional()
        .map_err(err)
    }

    pub fn delete_note(&self, kind: &str, key: &str) -> Result<bool> {
        if kind == "playlist_entry" {
            if let Some((pid, _)) = split_entry_key(key) {
                self.before_playlist_edit(pid)?;
            }
        } else if kind == "playlist" {
            self.before_playlist_edit(key)?;
        }
        let conn = self.lock_connection()?;
        let changed = conn
            .execute(
                "DELETE FROM notes WHERE target_kind=?1 AND target_key=?2",
                params![kind, key],
            )
            .map_err(err)?;
        Ok(changed > 0)
    }

    /// Notes for several targets at once, in the order of `targets`.
    /// Missing targets are skipped; orphaned entry notes are never returned.
    pub fn notes_for_targets(&self, targets: &[(String, String)]) -> Result<Vec<Note>> {
        let conn = self.lock_connection()?;
        let mut found = Vec::new();
        for (kind, key) in targets {
            if kind == "playlist_entry" && !entry_exists(&conn, key)? {
                continue;
            }
            if let Some(note) = conn
                .query_row(
                    &format!(
                        "SELECT {NOTE_COLUMNS} FROM notes WHERE target_kind=?1 AND target_key=?2"
                    ),
                    params![kind, key],
                    note_from_row,
                )
                .optional()
                .map_err(err)?
            {
                found.push(note);
            }
        }
        Ok(found)
    }

    /// Number of track notes per album, where `album_key` maps a listing's
    /// metadata to its album key (None when it has no album).
    pub fn track_note_album_counts(
        &self,
        album_key: impl Fn(&serde_json::Value) -> Option<String>,
    ) -> Result<std::collections::HashMap<String, u32>> {
        let conn = self.lock_connection()?;
        let mut statement = conn
            .prepare(
                "SELECT DISTINCT l.id,l.metadata FROM notes n
                 JOIN catalog_listings l ON (l.id=n.target_key AND l.id=l.recording_id)
                   OR n.target_key='version:'||l.id
                 WHERE n.target_kind='track'",
            )
            .map_err(err)?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        let mut counts = std::collections::HashMap::new();
        for raw in rows {
            let metadata = serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_default();
            if let Some(key) = album_key(&metadata) {
                *counts.entry(key).or_insert(0) += 1;
            }
        }
        Ok(counts)
    }

    /// Which of `targets` have a note (one connection lock for the batch).
    /// Entry notes whose entry no longer exists are not reported.
    pub fn existing_note_targets(
        &self,
        targets: &[(String, String)],
    ) -> Result<std::collections::HashSet<(String, String)>> {
        let conn = self.lock_connection()?;
        let mut found = std::collections::HashSet::new();
        let mut statement = conn
            .prepare("SELECT EXISTS(SELECT 1 FROM notes WHERE target_kind=?1 AND target_key=?2)")
            .map_err(err)?;
        for (kind, key) in targets {
            let exists: bool = statement
                .query_row(params![kind, key], |row| row.get(0))
                .map_err(err)?;
            if exists && (kind != "playlist_entry" || entry_exists(&conn, key)?) {
                found.insert((kind.clone(), key.clone()));
            }
        }
        Ok(found)
    }

    /// Lists notes, newest update first. `query` matches the note text.
    /// Orphaned entry notes are pruned first.
    pub fn list_notes(
        &self,
        kind: Option<&str>,
        query: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<NotePage> {
        if let Some(kind) = kind {
            if !is_note_kind(kind) {
                return Err(format!("Unknown note target kind: {kind}"));
            }
        }
        let limit = limit.clamp(1, 1000) as i64;
        let query = query.map(str::trim).filter(|value| !value.is_empty());
        if query.is_some_and(folds_to_nothing) {
            // A query of only combining marks would otherwise become `%%` and match every row.
            return Ok(NotePage {
                items: Vec::new(),
                total: 0,
            });
        }
        let pattern = query.map(|value| like_pattern(&value.chars().take(200).collect::<String>()));
        let conn = self.lock_connection()?;
        prune_orphan_entry_notes(&conn)?;
        let filter =
            "(?1 IS NULL OR target_kind=?1) AND (?2 IS NULL OR search_fold(body) LIKE ?2 ESCAPE '\\' OR search_fold(target_label) LIKE ?2 ESCAPE '\\')";
        let total: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM notes WHERE {filter}"),
                params![kind, pattern],
                |row| row.get(0),
            )
            .map_err(err)?;
        let mut statement = conn
            .prepare(&format!(
                "SELECT {NOTE_COLUMNS} FROM notes WHERE {filter}
                 ORDER BY updated_at DESC,id LIMIT ?3 OFFSET ?4"
            ))
            .map_err(err)?;
        let items = statement
            .query_map(params![kind, pattern, limit, offset as i64], note_from_row)
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(NotePage {
            items,
            total: total.max(0) as u64,
        })
    }

    /// Notes of every entry in one playlist (entry id -> note).
    pub fn list_playlist_entry_notes(&self, playlist_id: &str) -> Result<Vec<Note>> {
        let conn = self.lock_connection()?;
        let mut statement = conn
            .prepare(&format!(
                "SELECT {NOTE_COLUMNS} FROM notes
                 WHERE target_kind='playlist_entry' AND substr(target_key,1,?2)=?1
                   AND EXISTS(SELECT 1 FROM playlist_ordered_entries e
                              WHERE e.collection_id=?3
                                AND e.occurrence_id=substr(notes.target_key,?2+1))
                 ORDER BY target_key"
            ))
            .map_err(err)?;
        let prefix = format!("{playlist_id}/");
        let rows = statement
            .query_map(
                params![prefix, prefix.chars().count() as i64, playlist_id],
                note_from_row,
            )
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("notes.sqlite")).unwrap();
        (dir, store)
    }

    fn track(id: &str) -> Track {
        Track {
            id: format!("youtube:{id}"),
            provider: "youtube".into(),
            provider_id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            ..Track::default()
        }
    }

    #[test]
    fn upsert_keeps_one_note_per_target() {
        let (_dir, store) = store();
        let first = store
            .set_note("artist", "mb:1", "", "  loves  ", None)
            .unwrap();
        assert_eq!(first.body, "loves");
        let second = store
            .set_note("artist", "mb:1", "", "**better**", None)
            .unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.created_at, first.created_at);
        assert_eq!(second.body, "**better**");
        store
            .set_note("album", "mb:1", "", "same key other kind", None)
            .unwrap();
        assert_eq!(store.list_notes(None, None, 50, 0).unwrap().total, 2);
        assert_eq!(
            store.get_note("artist", "mb:1").unwrap().unwrap().body,
            "**better**"
        );
        assert!(store.delete_note("artist", "mb:1").unwrap());
        assert!(!store.delete_note("artist", "mb:1").unwrap());
        assert!(store.get_note("artist", "mb:1").unwrap().is_none());
    }

    #[test]
    fn work_and_work_recording_notes_round_trip_and_list_by_kind() {
        let (_dir, store) = store();
        let work = "bach|c:bwv 1007";
        let recording = format!("{work}\u{1f}[\"\",[\"anna\"]]");
        store
            .set_note("work", work, "Cello Suite 1", "about the work", None)
            .unwrap();
        store
            .set_note(
                "work_recording",
                &recording,
                "Anna",
                "about this recording",
                None,
            )
            .unwrap();
        assert!(store.set_note("work", work, "", "x", Some(1.0)).is_err());
        assert_eq!(
            store.get_note("work", work).unwrap().unwrap().body,
            "about the work"
        );
        let listed = store
            .list_notes(Some("work_recording"), None, 50, 0)
            .unwrap();
        assert_eq!(listed.total, 1);
        assert_eq!(listed.items[0].target_key, recording);
        assert!(store.delete_note("work", work).unwrap());
    }

    #[test]
    fn narrow_notes_table_is_widened_without_losing_notes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notes(
                id TEXT PRIMARY KEY,
                target_kind TEXT NOT NULL CHECK(target_kind IN ('artist','album','track','playlist','playlist_entry')),
                target_key TEXT NOT NULL,
                target_label TEXT NOT NULL DEFAULT '',
                body TEXT NOT NULL,
                position_seconds REAL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(target_kind,target_key)
             );
             CREATE INDEX notes_updated ON notes(updated_at);
             INSERT INTO notes VALUES('n1','track','t','L','keep me',3.5,'c','u');",
        )
        .unwrap();
        initialize(&conn).unwrap();
        initialize(&conn).unwrap();
        let (body, position): (String, Option<f64>) = conn
            .query_row(
                "SELECT body,position_seconds FROM notes WHERE id='n1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((body.as_str(), position), ("keep me", Some(3.5)));
        conn.execute(
            "INSERT INTO notes VALUES('n2','work','k','','w',NULL,'c','u')",
            [],
        )
        .unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='notes_before_work_kinds'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }

    #[test]
    fn validates_targets_bodies_and_positions() {
        let (_dir, store) = store();
        assert!(store.set_note("genre", "x", "", "a", None).is_err());
        assert!(store.set_note("artist", "", "", "a", None).is_err());
        assert!(store.set_note("artist", "k", "", "   ", None).is_err());
        assert!(store.set_note("artist", "k", "", "a", Some(5.0)).is_err());
        assert!(store.set_note("track", "k", "", "a", Some(-1.0)).is_err());
        assert!(store
            .set_note("track", "k", "", "a", Some(f64::NAN))
            .is_err());
        assert!(store
            .set_note("playlist_entry", "no-slash", "", "a", None)
            .is_err());
        assert!(store
            .set_note("playlist", "missing", "", "a", None)
            .is_err());
        let note = store
            .set_note("track", "k", "", "a\u{0}b", Some(12.34))
            .unwrap();
        assert_eq!(note.body, "ab");
        assert_eq!(note.position_seconds, Some(12.3));
        let long = "x".repeat(MAX_NOTE_BODY_CHARS + 50);
        assert!(store.set_note("track", "long", "", &long, None).is_err());
    }

    #[test]
    fn note_text_filter_folds_accents_both_ways() {
        let (_dir, store) = store();
        store
            .set_note("artist", "a", "Rosalía", "Loved Beyoncé live", None)
            .unwrap();
        for query in ["beyonce", "Beyoncé", "BEYONCE", "rosalia"] {
            assert_eq!(
                store.list_notes(None, Some(query), 50, 0).unwrap().total,
                1,
                "{query}"
            );
        }
        store
            .set_note("artist", "b", "", "plain beyonce note", None)
            .unwrap();
        assert_eq!(
            store
                .list_notes(None, Some("beyoncé"), 50, 0)
                .unwrap()
                .total,
            2
        );
    }

    #[test]
    fn a_combining_mark_only_filter_matches_nothing() {
        let (_dir, store) = store();
        store
            .set_note("artist", "a", "Rosalía", "a body", None)
            .unwrap();
        assert_eq!(
            store
                .list_notes(None, Some("\u{301}"), 50, 0)
                .unwrap()
                .total,
            0
        );
        assert_eq!(
            store
                .list_all_track_bookmarks(Some("\u{301}"), 50, 0)
                .unwrap()
                .total,
            0
        );
    }

    #[test]
    fn list_filters_by_kind_and_text_with_literal_wildcards() {
        let (_dir, store) = store();
        store
            .set_note("artist", "a", "", "Great live 100% energy", None)
            .unwrap();
        store
            .set_note("album", "b", "", "great studio", None)
            .unwrap();
        store.set_note("track", "c", "", "other", None).unwrap();
        assert_eq!(
            store.list_notes(Some("artist"), None, 50, 0).unwrap().total,
            1
        );
        assert_eq!(
            store.list_notes(None, Some("GREAT"), 50, 0).unwrap().total,
            2
        );
        assert_eq!(
            store.list_notes(None, Some("100%"), 50, 0).unwrap().total,
            1
        );
        assert_eq!(store.list_notes(None, Some("%"), 50, 0).unwrap().total, 1);
        assert_eq!(store.list_notes(None, Some("_"), 50, 0).unwrap().total, 0);
        store
            .set_note("album", "labelled", "Kind of Blue — Miles", "x", None)
            .unwrap();
        assert_eq!(
            store.list_notes(None, Some("miles"), 50, 0).unwrap().total,
            1
        );
        let page = store.list_notes(None, None, 2, 2).unwrap();
        assert_eq!((page.total, page.items.len()), (4, 2));
        assert!(store.list_notes(Some("bogus"), None, 5, 0).is_err());
    }

    #[test]
    fn entry_notes_follow_reorders_and_die_with_the_entry() {
        let (_dir, store) = store();
        let playlist = store.create_collection("Mix").unwrap();
        let (a, b) = (track("aaaaaaaaaaa"), track("bbbbbbbbbbb"));
        store
            .replace_playlist_entries(&playlist.id, &[a.clone(), b.clone()])
            .unwrap();
        let occurrences = store.list_playlist_occurrences(&playlist.id).unwrap();
        let (occ_a, occ_b) = (&occurrences[0], &occurrences[1]);
        assert_eq!(occ_a.listing_id, a.id);
        let key_a = entry_note_key(&playlist.id, &occ_a.occurrence_id);
        let key_b = entry_note_key(&playlist.id, &occ_b.occurrence_id);
        store
            .set_note("playlist_entry", &key_a, "", "opener", None)
            .unwrap();
        store
            .set_note("playlist_entry", &key_b, "", "closer", None)
            .unwrap();
        store
            .set_note("playlist", &playlist.id, "", "about the list", None)
            .unwrap();
        assert!(store
            .set_note(
                "playlist_entry",
                &entry_note_key(&playlist.id, "nope"),
                "",
                "x",
                None
            )
            .is_err());

        store
            .replace_playlist_entries(&playlist.id, &[b.clone(), a.clone()])
            .unwrap();
        assert_eq!(
            store
                .get_note("playlist_entry", &key_a)
                .unwrap()
                .unwrap()
                .body,
            "opener"
        );
        let in_list = store.list_playlist_entry_notes(&playlist.id).unwrap();
        assert_eq!(in_list.len(), 2);

        store.replace_playlist_entries(&playlist.id, &[b]).unwrap();
        assert!(store.get_note("playlist_entry", &key_a).unwrap().is_none());
        assert_eq!(
            store
                .get_note("playlist_entry", &key_b)
                .unwrap()
                .unwrap()
                .body,
            "closer"
        );
        let page = store
            .list_notes(Some("playlist_entry"), None, 50, 0)
            .unwrap();
        assert_eq!(page.total, 1);
        assert!(store.get_note("playlist", &playlist.id).unwrap().is_some());
    }

    #[test]
    fn library_search_finds_tracks_by_note_text() {
        let (_dir, store) = store();
        let found = track("aaaaaaaaaaa");
        let other = track("bbbbbbbbbbb");
        store.save_track(&found).unwrap();
        store.save_track(&other).unwrap();
        let recording = store.recording_id(&found.id).unwrap();
        store
            .set_note("track", &recording, "", "perfect for rainy sunrise", None)
            .unwrap();
        let (rows, total) = store
            .search_library_tracks(&["sunrise".into()], 10, 0)
            .unwrap();
        assert_eq!((total, rows.len()), (1, 1));
        assert_eq!(rows[0].id, found.id);
        assert_eq!(
            store
                .search_library_tracks(&["rainy".into(), "sunrise".into()], 10, 0)
                .unwrap()
                .1,
            1
        );
        assert_eq!(
            store
                .search_library_tracks(&["nothing".into()], 10, 0)
                .unwrap()
                .1,
            0
        );
    }

    #[test]
    fn existing_targets_reports_only_present_notes() {
        let (_dir, store) = store();
        store.set_note("album", "al", "", "x", None).unwrap();
        let found = store
            .existing_note_targets(&[
                ("album".into(), "al".into()),
                ("artist".into(), "al".into()),
                ("playlist_entry".into(), "p/ghost".into()),
            ])
            .unwrap();
        assert_eq!(found.len(), 1);
        assert!(found.contains(&("album".to_owned(), "al".to_owned())));
    }

    #[test]
    fn batch_lookup_preserves_order_and_skips_missing() {
        let (_dir, store) = store();
        store
            .set_note("album", "al", "", "album note", None)
            .unwrap();
        store
            .set_note("artist", "ar", "", "artist note", None)
            .unwrap();
        let notes = store
            .notes_for_targets(&[
                ("track".into(), "t".into()),
                ("artist".into(), "ar".into()),
                ("album".into(), "al".into()),
            ])
            .unwrap();
        assert_eq!(
            notes
                .iter()
                .map(|n| n.target_kind.as_str())
                .collect::<Vec<_>>(),
            ["artist", "album"]
        );
    }

    fn ids_of(store: &Store, view: &str, collection: Option<&str>, has_note: bool) -> Vec<String> {
        store
            .list_tracks_page_filtered(
                view, collection, 50, 0, None, None, None, None, None, None, None, None, has_note,
                None,
            )
            .unwrap()
            .0
            .into_iter()
            .map(|t| t.id)
            .collect()
    }

    #[test]
    fn has_note_filter_matches_version_and_musicbrainz_keyed_notes() {
        let (_dir, store) = store();
        let artist_mb = "11111111-2222-4333-8444-555555555555";
        let group_mb = "66666666-7777-4888-9999-aaaaaaaaaaaa";
        let mut ids = Vec::new();
        for (id, provenance) in [
            ("aaaaaaaaaaa", serde_json::json!({})),
            (
                "bbbbbbbbbbb",
                serde_json::json!({"artistCredits":[{"name":"Fred again..","id":artist_mb}]}),
            ),
            (
                "ccccccccccc",
                serde_json::json!({"releaseGroupId":group_mb}),
            ),
            ("ddddddddddd", serde_json::json!({})),
        ] {
            let mut t = track(id);
            t.artist = if id == "ddddddddddd" {
                "Fred again.."
            } else {
                "Other"
            }
            .into();
            if id == "bbbbbbbbbbb" {
                t.artist = "Fred again..".into();
            }
            t.album = Some("Actual Life".into());
            t.provenance = provenance;
            store.save_track(&t).unwrap();
            ids.push(t.id);
        }
        // A version-only note matches just its own listing.
        store
            .set_note("track", &version_note_key(&ids[0]), "", "v", None)
            .unwrap();
        assert_eq!(ids_of(&store, "library", None, true), [ids[0].clone()]);
        // An artist note under the MusicBrainz key matches the track that carries the id.
        store
            .set_note("artist", &format!("mb:{artist_mb}"), "", "a", None)
            .unwrap();
        let noted = ids_of(&store, "library", None, true);
        assert!(
            noted.contains(&ids[1]) && !noted.contains(&ids[3]),
            "{noted:?}"
        );
        // ...and a recorded name alias lets a track without MusicBrainz data find it.
        store
            .add_note_key_alias(
                "artist",
                &artist_key("Fred again..").unwrap(),
                &format!("mb:{artist_mb}"),
            )
            .unwrap();
        assert!(ids_of(&store, "library", None, true).contains(&ids[3]));
        // Album notes keyed by release group.
        store
            .set_note("album", &format!("mb:{group_mb}"), "", "g", None)
            .unwrap();
        assert!(ids_of(&store, "library", None, true).contains(&ids[2]));
        // Version notes are counted per album like track notes.
        let counts = store
            .track_note_album_counts(|m| m["album"].as_str().map(str::to_owned))
            .unwrap();
        assert_eq!(counts.get("Actual Life"), Some(&1));
    }

    #[test]
    fn has_note_filter_matches_track_entry_album_and_artist_notes() {
        let (_dir, store) = store();
        let mut tracks = Vec::new();
        for (id, artist, album) in [
            ("aaaaaaaaaaa", "Plain", None),
            ("bbbbbbbbbbb", "Fred again.. feat. Someone", None),
            ("ccccccccccc", "Other", Some("Kind of Blue")),
            ("ddddddddddd", "Nobody", None),
            ("eeeeeeeeeee", "Nobody", None),
            ("fffffffffff", "Nobody", Some("Unnoted")),
        ] {
            let mut t = track(id);
            t.artist = artist.into();
            t.album = album.map(str::to_owned);
            t.album_artist = album.map(|_| "Miles Davis".to_owned());
            store.save_track(&t).unwrap();
            tracks.push(t);
        }
        let all = ids_of(&store, "library", None, false);
        assert_eq!(all.len(), 6);
        // No notes at all: the filter keeps nothing.
        assert!(ids_of(&store, "library", None, true).is_empty());

        let recording = store.recording_id(&tracks[0].id).unwrap();
        store.set_note("track", &recording, "", "t", None).unwrap();
        store
            .set_note(
                "artist",
                &artist_key("Fred again..").unwrap(),
                "",
                "a",
                None,
            )
            .unwrap();
        store
            .set_note(
                "album",
                &album_key("Miles Davis", "kind of blue").unwrap(),
                "",
                "b",
                None,
            )
            .unwrap();
        let noted = ids_of(&store, "library", None, true);
        let expected: Vec<String> = all
            .iter()
            .filter(|id| tracks[..3].iter().any(|t| &&t.id == id))
            .cloned()
            .collect();
        assert_eq!(
            noted, expected,
            "same relative order as the unfiltered list"
        );
        assert_eq!(noted.len(), 3);

        let playlist = store.create_collection("Mix").unwrap();
        store
            .replace_playlist_entries(
                &playlist.id,
                &[tracks[3].clone(), tracks[4].clone(), tracks[0].clone()],
            )
            .unwrap();
        let occurrences = store.list_playlist_occurrences(&playlist.id).unwrap();
        assert!(ids_of(&store, "collection", Some(&playlist.id), true) == [tracks[0].id.clone()]);
        store
            .set_note(
                "playlist_entry",
                &entry_note_key(&playlist.id, &occurrences[1].occurrence_id),
                "",
                "e",
                None,
            )
            .unwrap();
        assert_eq!(
            ids_of(&store, "collection", Some(&playlist.id), true),
            [tracks[4].id.clone(), tracks[0].id.clone()]
        );
        // The entry note does not mark the track elsewhere.
        assert_eq!(ids_of(&store, "library", None, true).len(), 3);
        let (_, total, _, _) = store
            .list_tracks_page_filtered(
                "collection",
                Some(&playlist.id),
                1,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                true,
                None,
            )
            .unwrap();
        assert_eq!(total, 2);
        let (prefix, prefix_total) = store
            .list_track_prefix_filtered(
                "collection",
                Some(&playlist.id),
                10,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                true,
                None,
            )
            .unwrap();
        assert_eq!((prefix.len(), prefix_total), (2, 2));
    }
}
