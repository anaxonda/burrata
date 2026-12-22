//! Listening data for "Last played" and "My plays" sorts. The history lives in its own database;
//! its per-track summary is copied into TEMP tables of the connection that sorts, only for the
//! duration of that query. A play counts for every listing of the same recording.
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

/// Fills `temp.page_play_stats` on `conn`. The caller reads the source before taking any store
/// connection, and calls [`clear`] when the query is done.
pub(crate) fn materialize(conn: &Connection, stats: &[PlayStat]) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS page_play_ids(track_id TEXT PRIMARY KEY,plays INTEGER NOT NULL,last_played REAL) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS page_play_stats(recording_id TEXT PRIMARY KEY,plays INTEGER NOT NULL,last_played REAL) WITHOUT ROWID;
         SAVEPOINT play_stats_materialize;",
    )
    .map_err(err)?;
    let filled = (|| -> Result<()> {
        clear(conn)?;
        let mut insert = conn
            .prepare_cached("INSERT OR REPLACE INTO temp.page_play_ids VALUES(?1,?2,?3)")
            .map_err(err)?;
        for stat in stats {
            insert
                .execute(params![stat.track_id, stat.plays, stat.last_played])
                .map_err(err)?;
        }
        conn.execute_batch(
            "INSERT INTO temp.page_play_stats SELECT l.recording_id,SUM(p.plays),MAX(p.last_played) FROM temp.page_play_ids p CROSS JOIN catalog_listings l ON l.id=p.track_id GROUP BY l.recording_id;
             DELETE FROM temp.page_play_ids;",
        )
        .map_err(err)
    })();
    conn.execute_batch(if filled.is_ok() {
        "RELEASE play_stats_materialize"
    } else {
        "ROLLBACK TO play_stats_materialize; RELEASE play_stats_materialize"
    })
    .map_err(err)?;
    filled
}

pub(crate) fn clear(conn: &Connection) -> Result<()> {
    conn.execute_batch("DELETE FROM temp.page_play_ids; DELETE FROM temp.page_play_stats;")
        .map_err(err)
}

impl Store {
    /// Set once by each host, right after it opens the history database.
    pub fn set_play_stats_source(&self, source: std::sync::Arc<dyn PlayStatsSource>) {
        let _ = self.play_stats.set(source);
    }

    /// The summary rows; empty without a source.
    pub(crate) fn play_stats_snapshot(&self) -> Result<Vec<PlayStat>> {
        self.play_stats
            .get()
            .map_or_else(|| Ok(Vec::new()), |source| source.play_stats())
    }

    /// Newest play (julian day) of any song of each playlist. History does not record which
    /// playlist a song was played from.
    pub fn collection_last_played(&self) -> Result<std::collections::HashMap<String, f64>> {
        let stats = self.play_stats_snapshot()?;
        let conn = self.lock_connection()?;
        materialize(&conn, &stats)?;
        let result = (|| -> Result<std::collections::HashMap<String, f64>> {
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
        })();
        clear(&conn)?;
        result
    }
}
