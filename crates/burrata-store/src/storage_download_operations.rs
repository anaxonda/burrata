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
         );
         CREATE TABLE IF NOT EXISTS download_imports(
            job_id TEXT PRIMARY KEY, source TEXT NOT NULL, asset_id TEXT, digest TEXT,
            attempt TEXT, done INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS pending_download_imports ON download_imports(done, attempt);
         CREATE TABLE IF NOT EXISTS download_handoffs(
            id TEXT PRIMARY KEY, manifest TEXT NOT NULL
         );",
    )
    .map_err(err)
}

impl Store {
    /// Connection-local triggers: only the host running the connector queues
    /// work. A completion and the ownership snapshot commit in one statement.
    pub fn enable_download_imports(&self) -> Result<()> {
        let conn = self.lock_connection()?;
        for (name, event) in [("created", "INSERT"), ("finished", "UPDATE OF state")] {
            conn.execute_batch(&format!("CREATE TEMP TRIGGER IF NOT EXISTS import_{name}
              AFTER {event} ON download_jobs WHEN NEW.state='completed'
               AND json_extract(NEW.payload,'$.outputPath') IS NOT NULL
              BEGIN
                INSERT INTO download_imports(job_id,source,asset_id,digest)
                  SELECT NEW.id, json_extract(NEW.payload,'$.outputPath'), a.id, a.hash
                  FROM (SELECT 1) LEFT JOIN local_assets a ON a.path=json_extract(NEW.payload,'$.outputPath')
                  WHERE true ON CONFLICT(job_id) DO NOTHING;
              END;")).map_err(err)?;
        }
        Ok(())
    }

    pub fn pending_download_imports(&self) -> Result<Vec<String>> {
        let conn = self.lock_connection()?;
        let mut stmt = conn
            .prepare("SELECT job_id FROM download_imports WHERE done=0 ORDER BY rowid")
            .map_err(err)?;
        let rows = stmt.query_map([], |r| r.get(0)).map_err(err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(err)
    }

    pub fn download_import(&self, id: &str) -> Result<Option<serde_json::Value>> {
        self.lock_connection()?.query_row("SELECT source,asset_id,digest,attempt,done FROM download_imports WHERE job_id=?1",[id],|r|{
            Ok(serde_json::json!({"source":r.get::<_,String>(0)?,"asset":r.get::<_,Option<String>>(1)?,
            "hash":r.get::<_,Option<String>>(2)?,"attempt":r.get::<_,Option<String>>(3)?,"done":r.get::<_,bool>(4)?}))
        }).optional().map_err(err)
    }

    pub fn download_handoff(&self, id: &str) -> Result<String> {
        self.lock_connection()?
            .query_row(
                "SELECT manifest FROM download_handoffs WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(err)
    }

    pub fn checkpoint_handoff(
        &self,
        id: &str,
        jobs: &[&str],
        manifest: &str,
        done: bool,
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        tx.execute("INSERT INTO download_handoffs VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET manifest=excluded.manifest",params![id,manifest]).map_err(err)?;
        for job in jobs {
            if tx.execute("UPDATE download_imports SET attempt=?1,done=?2 WHERE job_id=?3 AND done=0 AND (attempt IS NULL OR attempt=?1)",params![id,done,job]).map_err(err)?!=1{
                return Err("Download was already handed off".into())
            }
        }
        tx.commit().map_err(err)
    }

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
