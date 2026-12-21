//! Seek-bar bookmarks: user-named positions inside a playable source.
//!
//! Bookmarks are keyed by the same stable source identity that saved track
//! detections use, so a bookmark stays attached to the audio it was made on
//! (positions in a different upload of the same recording would not line up).
//! The table is additive schema created on open; it does not change
//! `user_version`.
use super::*;

pub const MAX_BOOKMARK_NAME_CHARS: usize = 200;
pub const MAX_BOOKMARK_NOTE_CHARS: usize = 4000;
const MAX_BOOKMARKS_PER_SOURCE: i64 = 500;
const MAX_TRACK_SNAPSHOT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrackBookmark {
    pub id: String,
    pub recording_id: Option<String>,
    pub source_key: String,
    pub track: Track,
    pub position_seconds: f64,
    pub name: String,
    pub note: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflict_texts: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrackBookmarkPage {
    pub items: Vec<TrackBookmark>,
    pub total: u64,
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS track_bookmarks(
            id TEXT PRIMARY KEY,
            recording_id TEXT,
            source_key TEXT NOT NULL,
            track_snapshot TEXT NOT NULL,
            position_seconds REAL NOT NULL,
            name TEXT NOT NULL,
            note TEXT NOT NULL DEFAULT '',
            created_at TEXT,
            updated_at TEXT
         );
         CREATE INDEX IF NOT EXISTS track_bookmarks_source ON track_bookmarks(source_key,position_seconds);
         CREATE INDEX IF NOT EXISTS track_bookmarks_recording ON track_bookmarks(recording_id);",
    )
    .map_err(err)
}

/// `m:ss`, or `h:mm:ss` from one hour.
pub fn format_bookmark_time(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as u64
    } else {
        0
    };
    let (hours, minutes, secs) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

fn clean_text(value: &str, max_chars: usize) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn bookmark_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrackBookmark> {
    let snapshot: String = row.get(3)?;
    Ok(TrackBookmark {
        conflict_texts: serde_json::from_str(&row.get::<_, String>(9)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
        })?,
        id: row.get(0)?,
        recording_id: row.get(1)?,
        source_key: row.get(2)?,
        track: serde_json::from_str(&snapshot).unwrap_or_default(),
        position_seconds: row.get(4)?,
        name: row.get(5)?,
        note: row.get(6)?,
        created_at: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
        updated_at: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
    })
}

const BOOKMARK_COLUMNS: &str =
    "id,recording_id,source_key,track_snapshot,position_seconds,name,note,created_at,updated_at,
    (SELECT json_group_array(content) FROM sync_text_versions WHERE domain='bookmark' AND local_key=id)";

fn like_pattern(query: &str) -> String {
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
    pub fn list_track_bookmarks(&self, source_key: &str) -> Result<Vec<TrackBookmark>> {
        let conn = self.lock_connection()?;
        let mut statement = conn
            .prepare(&format!(
                "SELECT {BOOKMARK_COLUMNS} FROM track_bookmarks WHERE source_key=?1
                 ORDER BY position_seconds,created_at,id LIMIT ?2"
            ))
            .map_err(err)?;
        let rows = statement
            .query_map(
                params![source_key, MAX_BOOKMARKS_PER_SOURCE],
                bookmark_from_row,
            )
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(rows)
    }

    pub fn get_track_bookmark(&self, id: &str) -> Result<Option<TrackBookmark>> {
        let conn = self.lock_connection()?;
        conn.query_row(
            &format!("SELECT {BOOKMARK_COLUMNS} FROM track_bookmarks WHERE id=?1"),
            [id],
            bookmark_from_row,
        )
        .optional()
        .map_err(err)
    }

    pub fn create_track_bookmark(
        &self,
        source_key: &str,
        recording_id: Option<&str>,
        track: &Track,
        position_seconds: f64,
        name: Option<&str>,
    ) -> Result<TrackBookmark> {
        if source_key.is_empty() || source_key.len() > 256 {
            return Err("Bookmark source identity is invalid".into());
        }
        if !position_seconds.is_finite() || position_seconds < 0.0 {
            return Err("Bookmark position must be a finite, non-negative time".into());
        }
        if let Some(duration) = track.duration_seconds.filter(|d| d.is_finite() && *d > 0.0) {
            if position_seconds > duration + 1.0 {
                return Err("Bookmark position is past the end of the track".into());
            }
        }
        let position_seconds = (position_seconds * 10.0).round() / 10.0;
        let name = name
            .map(|value| clean_text(value, MAX_BOOKMARK_NAME_CHARS))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| format!("Bookmark {}", format_bookmark_time(position_seconds)));
        let snapshot = encode(track)?;
        if snapshot.len() > MAX_TRACK_SNAPSHOT_BYTES {
            return Err("Track details are too large to bookmark".into());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let id = uuid::Uuid::new_v4().to_string();
        let recording_id = recording_id.filter(|value| !value.is_empty() && value.len() <= 512);
        {
            let conn = self.lock_connection()?;
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM track_bookmarks WHERE source_key=?1",
                    [source_key],
                    |row| row.get(0),
                )
                .map_err(err)?;
            if count >= MAX_BOOKMARKS_PER_SOURCE {
                return Err("This track already has the maximum number of bookmarks".into());
            }
            conn.execute(
                "INSERT INTO track_bookmarks(id,recording_id,source_key,track_snapshot,position_seconds,name,note,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,'',?7,?7)",
                params![id, recording_id, source_key, snapshot, position_seconds, name, now],
            )
            .map_err(err)?;
        }
        self.get_track_bookmark(&id)?
            .ok_or_else(|| "Bookmark was not saved".to_owned())
    }

    pub fn update_track_bookmark(&self, id: &str, name: &str, note: &str) -> Result<TrackBookmark> {
        let name = clean_text(name, MAX_BOOKMARK_NAME_CHARS);
        if name.is_empty() {
            return Err("Bookmark name cannot be empty".into());
        }
        let note = clean_text(note, usize::MAX);
        if note.chars().count() > MAX_BOOKMARK_NOTE_CHARS {
            return Err("Bookmark note exceeds 4,000 characters. Shorten it before saving.".into());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let changed = {
            let conn = self.lock_connection()?;
            conn.execute(
                "UPDATE track_bookmarks SET name=?2,note=?3,updated_at=?4 WHERE id=?1",
                params![id, name, note, now],
            )
            .map_err(err)?
        };
        if changed == 0 {
            return Err("Bookmark no longer exists".into());
        }
        self.get_track_bookmark(id)?
            .ok_or_else(|| "Bookmark no longer exists".to_owned())
    }

    pub fn delete_track_bookmark(&self, id: &str) -> Result<bool> {
        let conn = self.lock_connection()?;
        let changed = conn
            .execute("DELETE FROM track_bookmarks WHERE id=?1", [id])
            .map_err(err)?;
        Ok(changed > 0)
    }

    /// Bookmarks across the library, grouped by track (newest track activity
    /// first, then position). `query` filters names, notes, titles and artists.
    pub fn list_all_track_bookmarks(
        &self,
        query: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<TrackBookmarkPage> {
        let limit = limit.clamp(1, 1000) as i64;
        let offset = offset as i64;
        let query = query.map(str::trim).filter(|value| !value.is_empty());
        if query.is_some_and(super::notes::folds_to_nothing) {
            return Ok(TrackBookmarkPage {
                items: Vec::new(),
                total: 0,
            });
        }
        let pattern = query.map(|value| like_pattern(&value.chars().take(200).collect::<String>()));
        let filter =
            "(?1 IS NULL OR search_fold(name) LIKE ?1 ESCAPE '\\' OR search_fold(note) LIKE ?1 ESCAPE '\\'
            OR search_fold(coalesce(json_extract(track_snapshot,'$.title'),'')) LIKE ?1 ESCAPE '\\'
            OR search_fold(coalesce(json_extract(track_snapshot,'$.artist'),'')) LIKE ?1 ESCAPE '\\')";
        let conn = self.lock_connection()?;
        let total: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM track_bookmarks WHERE {filter}"),
                params![pattern],
                |row| row.get(0),
            )
            .map_err(err)?;
        let mut statement = conn
            .prepare(&format!(
                "SELECT {BOOKMARK_COLUMNS} FROM track_bookmarks b WHERE {filter}
                 ORDER BY (SELECT max(coalesce(updated_at,'')) FROM track_bookmarks s WHERE s.source_key=b.source_key) DESC,
                          source_key, position_seconds, id
                 LIMIT ?2 OFFSET ?3"
            ))
            .map_err(err)?;
        let items = statement
            .query_map(params![pattern, limit, offset], bookmark_from_row)
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(TrackBookmarkPage {
            items,
            total: total.max(0) as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("bookmarks.sqlite")).unwrap();
        (dir, store)
    }

    fn track(title: &str) -> Track {
        Track {
            id: format!("library:{title}"),
            provider: "youtube".into(),
            provider_id: "abcdefghijk".into(),
            title: title.into(),
            artist: "Artist".into(),
            duration_seconds: Some(600.0),
            ..Track::default()
        }
    }

    #[test]
    fn formats_bookmark_times() {
        assert_eq!(format_bookmark_time(0.0), "0:00");
        assert_eq!(format_bookmark_time(65.9), "1:05");
        assert_eq!(format_bookmark_time(3725.0), "1:02:05");
        assert_eq!(format_bookmark_time(f64::NAN), "0:00");
    }

    #[test]
    fn bookmark_filter_folds_accents() {
        let (_dir, store) = store();
        store
            .create_track_bookmark("k", None, &track("Déjà Vu"), 5.0, Some("Beyoncé drop"))
            .unwrap();
        for query in ["deja vu", "beyonce", "Déjà", "BEYONCÉ"] {
            assert_eq!(
                store
                    .list_all_track_bookmarks(Some(query), 50, 0)
                    .unwrap()
                    .total,
                1,
                "{query}"
            );
        }
    }

    #[test]
    fn create_list_update_delete_round_trip() {
        let (_dir, store) = store();
        let first = store
            .create_track_bookmark("key-a", Some("library:Mix"), &track("Mix"), 125.04, None)
            .unwrap();
        assert_eq!(first.name, "Bookmark 2:05");
        assert_eq!(first.note, "");
        assert_eq!(first.position_seconds, 125.0);
        assert_eq!(first.track.title, "Mix");
        store
            .create_track_bookmark("key-a", None, &track("Mix"), 30.0, Some("  Intro  "))
            .unwrap();
        store
            .create_track_bookmark("key-b", None, &track("Other"), 10.0, Some("Drop"))
            .unwrap();
        let listed = store.list_track_bookmarks("key-a").unwrap();
        assert_eq!(
            listed.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            ["Intro", "Bookmark 2:05"]
        );

        let updated = store
            .update_track_bookmark(&first.id, "Chorus", "great part")
            .unwrap();
        assert_eq!(
            (updated.name.as_str(), updated.note.as_str()),
            ("Chorus", "great part")
        );
        assert!(store.update_track_bookmark(&first.id, "   ", "x").is_err());

        assert!(store.delete_track_bookmark(&first.id).unwrap());
        assert!(!store.delete_track_bookmark(&first.id).unwrap());
        assert_eq!(store.list_track_bookmarks("key-a").unwrap().len(), 1);
    }

    #[test]
    fn rejects_invalid_positions() {
        let (_dir, store) = store();
        assert!(store
            .create_track_bookmark("k", None, &track("A"), -1.0, None)
            .is_err());
        assert!(store
            .create_track_bookmark("k", None, &track("A"), f64::INFINITY, None)
            .is_err());
        assert!(store
            .create_track_bookmark("k", None, &track("A"), 9999.0, None)
            .is_err());
        assert!(store
            .create_track_bookmark("", None, &track("A"), 1.0, None)
            .is_err());
    }

    #[test]
    fn library_listing_filters_and_pages() {
        let (_dir, store) = store();
        store
            .create_track_bookmark("k1", None, &track("Sunrise"), 1.0, Some("Start"))
            .unwrap();
        let second = store
            .create_track_bookmark("k1", None, &track("Sunrise"), 2.0, Some("Peak"))
            .unwrap();
        store
            .update_track_bookmark(&second.id, "Peak", "100% energy_drop")
            .unwrap();
        store
            .create_track_bookmark("k2", None, &track("Night"), 3.0, Some("End"))
            .unwrap();

        let all = store.list_all_track_bookmarks(None, 50, 0).unwrap();
        assert_eq!(all.total, 3);
        let by_title = store
            .list_all_track_bookmarks(Some("sunrise"), 50, 0)
            .unwrap();
        assert_eq!(by_title.total, 2);
        let by_note = store.list_all_track_bookmarks(Some("100%"), 50, 0).unwrap();
        assert_eq!(by_note.items.len(), 1);
        assert_eq!(by_note.items[0].id, second.id);
        // LIKE wildcards in the query are literal.
        assert_eq!(
            store
                .list_all_track_bookmarks(Some("_"), 50, 0)
                .unwrap()
                .total,
            1
        );
        let page = store.list_all_track_bookmarks(None, 2, 2).unwrap();
        assert_eq!((page.total, page.items.len()), (3, 1));
    }
}
