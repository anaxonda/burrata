//! Beat corrections made by tapping: one beat time inside the audio and the
//! tapped period, so the correction stays right when the beat grid is analysed
//! again. Keyed like bookmarks, by the audio they were tapped on. The table is
//! additive (no `user_version` change) and is not an analysis cache. Device sync
//! carries it next to the analysed beats (`storage_beat_sync.rs`).
use super::*;

#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BeatCorrection {
    /// Time of one beat, in milliseconds from the start of the audio.
    pub reference_ms: f64,
    /// Time between beats, in milliseconds.
    pub period_ms: f64,
}

/// Beat periods of 40 to 260 BPM.
const PERIOD_MS: std::ops::RangeInclusive<f64> = 230.0..=1500.0;
const MAX_REFERENCE_MS: f64 = 86_400_000.0;

impl BeatCorrection {
    /// Whether this correction may be stored for that audio.
    pub fn is_valid_for(&self, source_key: &str) -> bool {
        valid_source_key(source_key)
            && (0.0..=MAX_REFERENCE_MS).contains(&self.reference_ms)
            && PERIOD_MS.contains(&self.period_ms)
    }
}

fn valid_source_key(source_key: &str) -> bool {
    !source_key.is_empty() && source_key.len() <= 256
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS beat_corrections(
            source_key TEXT PRIMARY KEY,
            reference_ms REAL NOT NULL,
            period_ms REAL NOT NULL,
            updated_at TEXT NOT NULL
         );",
    )
    .map_err(err)
}

impl Store {
    pub fn beat_correction(&self, source_key: &str) -> Result<Option<BeatCorrection>> {
        self.lock_connection()?
            .query_row(
                "SELECT reference_ms,period_ms FROM beat_corrections WHERE source_key=?1",
                [source_key],
                |row| {
                    Ok(BeatCorrection {
                        reference_ms: row.get(0)?,
                        period_ms: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(err)
    }

    /// `None` removes the correction.
    pub fn set_beat_correction(
        &self,
        source_key: &str,
        correction: Option<BeatCorrection>,
    ) -> Result<()> {
        if !valid_source_key(source_key) {
            return Err("Beat correction source identity is invalid".into());
        }
        if correction.is_some_and(|c| !c.is_valid_for(source_key)) {
            return Err("Beat correction is out of range".into());
        }
        let conn = self.lock_connection()?;
        match correction {
            Some(c) => conn.execute(
                "INSERT INTO beat_corrections(source_key,reference_ms,period_ms,updated_at) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(source_key) DO UPDATE SET reference_ms=?2,period_ms=?3,updated_at=?4",
                params![source_key, c.reference_ms, c.period_ms, chrono::Utc::now().to_rfc3339()],
            ),
            None => conn.execute(
                "DELETE FROM beat_corrections WHERE source_key=?1",
                [source_key],
            ),
        }
        .map(|_| ())
        .map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_replaces_removes_and_survives_reopening() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("beats.sqlite");
        let first = BeatCorrection {
            reference_ms: 61_250.0,
            period_ms: 468.75,
        };
        {
            let store = Store::open_for_test(&path).unwrap();
            assert_eq!(store.beat_correction("song").unwrap(), None);
            store.set_beat_correction("song", Some(first)).unwrap();
        }
        let store = Store::open_for_test(&path).unwrap();
        assert_eq!(store.beat_correction("song").unwrap(), Some(first));
        let next = BeatCorrection {
            reference_ms: 900.0,
            ..first
        };
        store.set_beat_correction("song", Some(next)).unwrap();
        assert_eq!(store.beat_correction("song").unwrap(), Some(next));
        for bad in [
            BeatCorrection {
                period_ms: 100.0,
                ..first
            },
            BeatCorrection {
                reference_ms: -1.0,
                ..first
            },
            BeatCorrection {
                reference_ms: f64::NAN,
                ..first
            },
        ] {
            assert!(store.set_beat_correction("song", Some(bad)).is_err());
        }
        store.set_beat_correction("song", None).unwrap();
        assert_eq!(store.beat_correction("song").unwrap(), None);
    }
}
