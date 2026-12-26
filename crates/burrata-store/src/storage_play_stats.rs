//! Listening data for "Last played" and "My plays" sorts. The history lives in its own database;
//! its per-track summary is copied into TEMP tables of the connection that sorts and kept there
//! until the history or the listing-to-recording mapping changes. A play counts for every listing
//! of the same recording.
use super::*;

/// One summary row of the listening history.
#[derive(Debug, Clone)]
pub struct PlayStat {
    pub track_id: String,
    pub plays: i64,
    /// Julian day of the newest play.
    pub last_played: Option<f64>,
}

pub trait PlayStatsSource: Send + Sync {
    fn play_stats(&self) -> std::result::Result<Vec<PlayStat>, String>;

    /// Changes whenever [`Self::play_stats`] may return something else. `None`: unknown, so
    /// nothing read from this source is reused.
    fn play_stats_revision(&self) -> std::result::Result<Option<(u64, i64)>, String> {
        Ok(None)
    }
}

/// The summary at one history revision.
#[derive(Clone, Default)]
pub(crate) struct PlayStatsSnapshot {
    revision: Option<(u64, i64)>,
    rows: std::sync::Arc<Vec<PlayStat>>,
}

#[derive(Default)]
pub(crate) struct PlayStatsState {
    source: std::sync::OnceLock<std::sync::Arc<dyn PlayStatsSource>>,
    latest: Mutex<Option<PlayStatsSnapshot>>,
}

/// Counts every change of which listings belong to which recording, whoever makes it (import,
/// sync, merge, removal). The upsert survives a backup that emptied the table.
const MAPPING_REVISION_SQL: &str = "
CREATE TABLE IF NOT EXISTS play_mapping_revision(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);
CREATE TRIGGER IF NOT EXISTS play_mapping_listing_added AFTER INSERT ON catalog_listings BEGIN
  INSERT INTO play_mapping_revision(id,revision) VALUES(1,1) ON CONFLICT(id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER IF NOT EXISTS play_mapping_listing_moved AFTER UPDATE OF id,recording_id ON catalog_listings
WHEN OLD.id IS NOT NEW.id OR OLD.recording_id IS NOT NEW.recording_id BEGIN
  INSERT INTO play_mapping_revision(id,revision) VALUES(1,1) ON CONFLICT(id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER IF NOT EXISTS play_mapping_listing_removed AFTER DELETE ON catalog_listings BEGIN
  INSERT INTO play_mapping_revision(id,revision) VALUES(1,1) ON CONFLICT(id) DO UPDATE SET revision=revision+1;
END;
";

pub(crate) fn install(conn: &Connection) -> Result<()> {
    conn.execute_batch(MAPPING_REVISION_SQL).map_err(err)
}

#[cfg(test)]
thread_local! {
    static PROJECTION_INSERTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Sort ids that read the listening history.
pub fn is_listening_sort(field: &str) -> bool {
    matches!(field, "lastPlayed" | "myPlays")
}

/// SQL for one recording's value; NULL when it was never played.
pub(crate) fn recording_sort_sql(field: &str, recording_id: &str) -> Option<String> {
    let column = match field {
        "lastPlayed" => "last_played",
        "myPlays" => "plays",
        _ => return None,
    };
    Some(format!(
        "(SELECT {column} FROM temp.page_play_stats WHERE recording_id={recording_id})"
    ))
}

/// Brings `temp.page_play_stats` on `conn` up to date; unchanged history and mapping cost two
/// revision reads. The caller takes the snapshot before any store connection.
pub(crate) fn materialize(conn: &Connection, stats: &PlayStatsSnapshot) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS page_play_ids(track_id TEXT PRIMARY KEY,plays INTEGER NOT NULL,last_played REAL) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS page_play_stats(recording_id TEXT PRIMARY KEY,plays INTEGER NOT NULL,last_played REAL) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS page_play_key(changes INTEGER NOT NULL,data_version INTEGER NOT NULL,mapping INTEGER NOT NULL);
         SAVEPOINT play_stats_materialize;",
    )
    .map_err(err)?;
    let filled = (|| -> Result<()> {
        // Read inside the savepoint: the same snapshot as the join below.
        let mapping: i64 = conn
            .query_row(
                "SELECT COALESCE((SELECT revision FROM main.play_mapping_revision WHERE id=1),0)",
                [],
                |row| row.get(0),
            )
            .map_err(err)?;
        let key = stats
            .revision
            .map(|(changes, data_version)| (changes as i64, data_version, mapping));
        if let Some((changes, data_version, mapping)) = key {
            let current: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM temp.page_play_key WHERE changes=?1 AND data_version=?2 AND mapping=?3)",
                    params![changes, data_version, mapping],
                    |row| row.get(0),
                )
                .map_err(err)?;
            if current {
                return Ok(());
            }
        }
        conn.execute_batch(
            "DELETE FROM temp.page_play_key; DELETE FROM temp.page_play_ids; DELETE FROM temp.page_play_stats;",
        )
        .map_err(err)?;
        let mut insert = conn
            .prepare_cached("INSERT OR REPLACE INTO temp.page_play_ids VALUES(?1,?2,?3)")
            .map_err(err)?;
        for stat in stats.rows.iter() {
            insert
                .execute(params![stat.track_id, stat.plays, stat.last_played])
                .map_err(err)?;
            #[cfg(test)]
            PROJECTION_INSERTS.with(|count| count.set(count.get() + 1));
        }
        conn.execute_batch(
            "INSERT INTO temp.page_play_stats SELECT l.recording_id,SUM(p.plays),MAX(p.last_played) FROM temp.page_play_ids p CROSS JOIN catalog_listings l ON l.id=p.track_id GROUP BY l.recording_id;
             DELETE FROM temp.page_play_ids;",
        )
        .map_err(err)?;
        if let Some((changes, data_version, mapping)) = key {
            conn.execute(
                "INSERT INTO temp.page_play_key VALUES(?1,?2,?3)",
                params![changes, data_version, mapping],
            )
            .map_err(err)?;
        }
        Ok(())
    })();
    conn.execute_batch(if filled.is_ok() {
        "RELEASE play_stats_materialize"
    } else {
        "ROLLBACK TO play_stats_materialize; RELEASE play_stats_materialize"
    })
    .map_err(err)?;
    filled
}

impl Store {
    /// Set once by each host, right after it opens the history database.
    pub fn set_play_stats_source(&self, source: std::sync::Arc<dyn PlayStatsSource>) {
        let _ = self.play_stats.source.set(source);
    }

    /// The summary rows, read again only when the history changed; empty without a source.
    pub(crate) fn play_stats_snapshot(&self) -> Result<PlayStatsSnapshot> {
        let Some(source) = self.play_stats.source.get() else {
            return Ok(PlayStatsSnapshot::default());
        };
        // Before the rows: a write in between only causes one more refresh.
        let revision = source.play_stats_revision()?;
        if revision.is_some() {
            let latest = self.play_stats.latest.lock().map_err(err)?;
            if let Some(snapshot) = latest.as_ref().filter(|s| s.revision == revision) {
                return Ok(snapshot.clone());
            }
        }
        let snapshot = PlayStatsSnapshot {
            revision,
            rows: std::sync::Arc::new(source.play_stats()?),
        };
        if revision.is_some() {
            *self.play_stats.latest.lock().map_err(err)? = Some(snapshot.clone());
        }
        Ok(snapshot)
    }

    /// Newest play (julian day) of any song of each playlist. History does not record which
    /// playlist a song was played from.
    pub fn collection_last_played(&self) -> Result<std::collections::HashMap<String, f64>> {
        let stats = self.play_stats_snapshot()?;
        let conn = self.lock_connection()?;
        materialize(&conn, &stats)?;
        let mut statement = conn
                .prepare(
                    "WITH members(collection_id,recording_id) AS (
                        SELECT e.collection_id,l.recording_id FROM playlist_ordered_entries e JOIN catalog_listings l ON l.id=e.listing_id
                        UNION ALL
                        SELECT m.collection_id,m.recording_id FROM collection_members m WHERE NOT EXISTS(SELECT 1 FROM playlist_ordered_collections o WHERE o.collection_id=m.collection_id))
                     SELECT m.collection_id,MAX(s.last_played) FROM members m JOIN temp.page_play_stats s ON s.recording_id=m.recording_id WHERE s.last_played IS NOT NULL GROUP BY m.collection_id",
                )
                .map_err(err)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(err)?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Source {
        revision: AtomicU64,
        reads: AtomicUsize,
    }

    impl PlayStatsSource for Source {
        fn play_stats(&self) -> std::result::Result<Vec<PlayStat>, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            // The first track is played more once the history revision moves.
            let extra = self.revision.load(Ordering::SeqCst) as i64 * 10;
            Ok(
                [("fixture:a", 1 + extra), ("fixture:b", 2), ("fixture:c", 3)]
                    .map(|(id, plays)| PlayStat {
                        track_id: id.into(),
                        plays,
                        last_played: Some(plays as f64),
                    })
                    .to_vec(),
            )
        }

        fn play_stats_revision(&self) -> std::result::Result<Option<(u64, i64)>, String> {
            Ok(Some((self.revision.load(Ordering::SeqCst), 0)))
        }
    }

    #[test]
    fn listening_projection_is_reused_until_history_or_mapping_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        let tracks = ["a", "b", "c"].map(|id| Track {
            id: format!("fixture:{id}"),
            provider: "fixture".into(),
            provider_id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            ..Track::default()
        });
        store.save_library_tracks(&tracks).unwrap();
        let source = std::sync::Arc::new(Source::default());
        store.set_play_stats_source(source.clone());
        let page = |offset| -> Vec<String> {
            store
                .list_tracks_page(
                    "library",
                    None,
                    1,
                    offset,
                    None,
                    Some("myPlays"),
                    Some("desc"),
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
                .0
                .into_iter()
                .map(|track| track.title)
                .collect()
        };
        let all = || [page(0), page(1), page(2)].concat();
        // Every pooled reader builds its own projection once.
        for _ in 0..4 {
            all();
        }
        let inserts = PROJECTION_INSERTS.with(std::cell::Cell::get);
        for _ in 0..10 {
            assert_eq!(all(), ["c", "b", "a"]);
        }
        assert_eq!(PROJECTION_INSERTS.with(std::cell::Cell::get), inserts);
        assert_eq!(source.reads.load(Ordering::SeqCst), 1);

        source.revision.store(1, Ordering::SeqCst);
        for _ in 0..4 {
            assert_eq!(all()[0], "a");
        }
        assert_eq!(source.reads.load(Ordering::SeqCst), 2);

        // Merging recordings: b's listing joins a's, which then has 3 plays and ties with c.
        source.revision.store(0, Ordering::SeqCst);
        assert_eq!(all(), ["c", "b", "a"]);
        let reads = source.reads.load(Ordering::SeqCst);
        store
            .lock_connection()
            .unwrap()
            .execute_batch(
                "UPDATE catalog_listings SET recording_id='fixture:a' WHERE id='fixture:b'",
            )
            .unwrap();
        for _ in 0..4 {
            assert_eq!(all(), ["a", "c"]);
        }
        assert_eq!(source.reads.load(Ordering::SeqCst), reads);
    }
}
