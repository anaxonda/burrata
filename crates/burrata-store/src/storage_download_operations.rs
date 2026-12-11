//! Album and playlist download operations, kept so they survive a restart of
//! the host (the headless daemon). One row per operation; the payload is the
//! host's own serialization. The table is additive schema created on open; it
//! does not change `user_version`.
use super::*;

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS download_operations(
            id TEXT PRIMARY KEY,
            seq INTEGER NOT NULL,
            payload TEXT NOT NULL
         );",
    )
    .map_err(err)
}

impl Store {
    /// Insert or replace an operation. `seq` keeps the start order.
    pub fn save_download_operation(&self, id: &str, seq: i64, payload: &str) -> Result<()> {
        let conn = self.lock_connection()?;
        conn.execute(
            "INSERT INTO download_operations(id,seq,payload) VALUES(?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",
            params![id, seq, payload],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Every saved operation as `(id, seq, payload)`, oldest first.
    pub fn list_download_operations(&self) -> Result<Vec<(String, i64, String)>> {
        let conn = self.lock_connection()?;
        let mut statement = conn
            .prepare("SELECT id,seq,payload FROM download_operations ORDER BY seq")
            .map_err(err)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(rows)
    }

    pub fn delete_download_operation(&self, id: &str) -> Result<()> {
        let conn = self.lock_connection()?;
        conn.execute("DELETE FROM download_operations WHERE id=?1", params![id])
            .map_err(err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_round_trip_in_start_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("ops.sqlite")).unwrap();
        store.save_download_operation("b", 2, "{\"n\":2}").unwrap();
        store.save_download_operation("a", 1, "{\"n\":1}").unwrap();
        store.save_download_operation("a", 1, "{\"n\":3}").unwrap();
        let all = store.list_download_operations().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], ("a".into(), 1, "{\"n\":3}".into()));
        store.delete_download_operation("a").unwrap();
        assert_eq!(store.list_download_operations().unwrap().len(), 1);
    }
}
