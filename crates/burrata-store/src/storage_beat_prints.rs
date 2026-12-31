//! Onset prints of songs whose beats this device analysed, so that another version
//! of the same recording can take them over (`burrata-engine::beat_reuse`). Local
//! only: neither synced nor in backups. The table is additive and holds copies.
use super::beat_sync::{pack, unpack};
use super::*;
use burrata_core::analysis_model::{
    AnalysisResource, BeatGridMeasurement, BeatLevels, BEAT_METHOD,
};

/// About 12 KB each.
const MAX_PRINTS: i64 = 1_500;
/// About 11 KB each.
const MAX_LEVELS: i64 = 5_000;
/// Compared for one song.
const VERSIONS: i64 = 3;

pub struct BeatPrint {
    pub grid: BeatGridMeasurement,
    pub duration: f64,
    pub print: Vec<u8>,
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS beat_prints(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,key TEXT NOT NULL UNIQUE,
            recording_id TEXT NOT NULL,method INTEGER NOT NULL,beats BLOB NOT NULL,print BLOB NOT NULL);
         CREATE INDEX IF NOT EXISTS beat_prints_recording ON beat_prints(recording_id,seq);
         CREATE TABLE IF NOT EXISTS beat_levels(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,file_hash TEXT NOT NULL UNIQUE,
            start_ms REAL NOT NULL,level TEXT NOT NULL);",
    )
    .map_err(err)
}

/// Resources that are not proven to be the recording have no key.
fn names(resource: &AnalysisResource) -> Option<(String, &str)> {
    let (AnalysisResource::RegisteredAsset { recording_id, .. }
    | AnalysisResource::Stream { recording_id, .. }) = resource;
    Some((resource.shared_beat_key()?, recording_id))
}

impl Store {
    /// The zoomed drawing of a file. Not in its analysis record: library lists read
    /// those for every song they show.
    pub fn save_beat_levels(&self, file_hash: &str, levels: &BeatLevels) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        Self::put_levels(&tx, file_hash, levels)?;
        tx.commit().map_err(err)
    }

    pub(super) fn put_levels(tx: &Connection, file_hash: &str, levels: &BeatLevels) -> Result<()> {
        tx.execute(
            "INSERT OR REPLACE INTO beat_levels(file_hash,start_ms,level) VALUES(?1,?2,?3)",
            params![file_hash, levels.start_ms, levels.values],
        )
        .map_err(err)?;
        tx.execute(
            "DELETE FROM beat_levels WHERE seq<=(SELECT seq FROM beat_levels ORDER BY seq DESC LIMIT 1 OFFSET ?1)",
            [MAX_LEVELS],
        )
        .map_err(err)?;
        Ok(())
    }

    pub fn beat_levels(&self, file_hash: &str) -> Result<Option<BeatLevels>> {
        self.lock_read_connection()?
            .query_row(
                "SELECT start_ms,level FROM beat_levels WHERE file_hash=?1",
                [file_hash],
                |r| {
                    Ok(BeatLevels {
                        start_ms: r.get(0)?,
                        values: r.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(err)
    }

    pub fn save_beat_print(
        &self,
        resource: &AnalysisResource,
        duration: f64,
        grid: &BeatGridMeasurement,
        print: &[u8],
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        Self::put_print(&tx, resource, duration, grid, print)?;
        tx.commit().map_err(err)
    }

    pub(super) fn put_print(
        tx: &Connection,
        resource: &AnalysisResource,
        duration: f64,
        grid: &BeatGridMeasurement,
        print: &[u8],
    ) -> Result<()> {
        let Some((key, recording)) = names(resource) else {
            return Ok(());
        };
        let beats = pack(duration, grid)?;
        tx.execute(
            "INSERT OR REPLACE INTO beat_prints(key,recording_id,method,beats,print) VALUES(?1,?2,?3,?4,?5)",
            params![key, recording, BEAT_METHOD, beats, print],
        )
        .map_err(err)?;
        tx.execute(
            "DELETE FROM beat_prints WHERE seq<=(SELECT seq FROM beat_prints ORDER BY seq DESC LIMIT 1 OFFSET ?1)",
            [MAX_PRINTS],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Other analysed audio of the recording `resource` belongs to, latest first.
    pub fn beat_prints(&self, resource: &AnalysisResource) -> Result<Vec<BeatPrint>> {
        let Some((key, recording)) = names(resource) else {
            return Ok(vec![]);
        };
        let conn = self.lock_read_connection()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT beats,print FROM beat_prints
                 WHERE recording_id=?1 AND key<>?2 AND method=?3 ORDER BY seq DESC LIMIT ?4",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map(params![recording, key, BEAT_METHOD, VERSIONS], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?))
            })
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(rows
            .into_iter()
            .filter_map(|(beats, print)| {
                let (duration, grid) = unpack(&beats)?;
                Some(BeatPrint {
                    grid,
                    duration,
                    print,
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_belong_to_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("levels.sqlite")).unwrap();
        let levels = |values: &str| BeatLevels {
            start_ms: 0.,
            values: values.into(),
        };
        store.save_beat_levels("one", &levels("#[#")).unwrap();
        store.save_beat_levels("one", &levels("#$[")).unwrap();
        assert_eq!(store.beat_levels("one").unwrap(), Some(levels("#$[")));
        assert_eq!(store.beat_levels("two").unwrap(), None);
    }

    #[test]
    fn prints_belong_to_a_recording_and_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("prints.sqlite")).unwrap();
        let song = |recording: &str, n: usize| AnalysisResource::RegisteredAsset {
            asset_id: format!("a{n}"),
            recording_id: recording.into(),
            file_hash: format!("{n:064x}"),
        };
        let grid = BeatGridMeasurement {
            method: Some(BeatGridMeasurement::MODEL.into()),
            version: 3,
            first_beat_ms: 140.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: 2,
            sections: vec![],
            beat_deltas_ms: vec![500],
            levels: None,
        };
        for n in 0..5u8 {
            store
                .save_beat_print(&song("one", n.into()), 200., &grid, &[n])
                .unwrap();
        }
        // Again for the same audio: replaced, and now the latest.
        store
            .save_beat_print(&song("one", 1), 200., &grid, &[9])
            .unwrap();
        let prints = |song| -> Vec<u8> {
            let found = store.beat_prints(&song).unwrap();
            assert!(found.iter().all(|p| p.grid == grid && p.duration == 200.));
            found.iter().map(|p| p.print[0]).collect()
        };
        assert_eq!(prints(song("one", 7)), [9, 4, 3]);
        assert_eq!(prints(song("one", 4)), [9, 3, 2], "never its own");
        assert!(prints(song("two", 7)).is_empty());
        // An unproven source neither gives nor takes.
        let unproven = AnalysisResource::Stream {
            recording_id: "one".into(),
            provider: "youtube".into(),
            source_identity_sha256: "b".repeat(64),
            audio_variant_sha256: None,
            playback_only: true,
        };
        store.save_beat_print(&unproven, 200., &grid, &[1]).unwrap();
        assert!(prints(unproven).is_empty());
        assert_eq!(prints(song("one", 7)), [9, 4, 3]);
    }
}
