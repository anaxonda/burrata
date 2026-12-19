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
         CREATE TABLE IF NOT EXISTS download_transfers(
            batch TEXT PRIMARY KEY,job TEXT NOT NULL,submission TEXT NOT NULL,
            evidence TEXT,survivor TEXT,step INTEGER NOT NULL DEFAULT 0,issue TEXT
         );
         CREATE TABLE IF NOT EXISTS download_scratch(
            batch TEXT NOT NULL, ticket TEXT PRIMARY KEY
         );
         CREATE INDEX IF NOT EXISTS transfer_jobs ON download_transfers(job);
         CREATE TABLE IF NOT EXISTS download_policy(version INTEGER NOT NULL);
         INSERT INTO download_policy SELECT 0 WHERE NOT EXISTS(SELECT 1 FROM download_policy);
         CREATE TABLE IF NOT EXISTS download_intentions(job_id TEXT PRIMARY KEY,version INTEGER NOT NULL,settings TEXT);
         CREATE TABLE IF NOT EXISTS download_bindings(job_id TEXT PRIMARY KEY,version INTEGER NOT NULL,seal TEXT,settings TEXT);
         CREATE TABLE IF NOT EXISTS download_imports(
            job_id TEXT PRIMARY KEY, source TEXT NOT NULL, asset_id TEXT, digest TEXT,
            attempt TEXT, done INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS pending_download_imports ON download_imports(done, attempt);
         CREATE TABLE IF NOT EXISTS download_handoffs(
            id TEXT PRIMARY KEY, manifest TEXT NOT NULL
         );
         -- When a job first finished, so clearing finished downloads after N days
         -- counts from completion, not from when the job was queued.
         CREATE TABLE IF NOT EXISTS download_finished(
            job_id TEXT PRIMARY KEY, finished_at TEXT NOT NULL
         );
         CREATE TRIGGER IF NOT EXISTS download_finished_insert
            AFTER INSERT ON download_jobs WHEN NEW.state='completed'
            BEGIN INSERT OR IGNORE INTO download_finished(job_id,finished_at)
              VALUES(NEW.id,strftime('%Y-%m-%dT%H:%M:%SZ','now')); END;
         CREATE TRIGGER IF NOT EXISTS download_finished_update
            AFTER UPDATE OF state ON download_jobs WHEN NEW.state='completed'
            BEGIN INSERT OR IGNORE INTO download_finished(job_id,finished_at)
              VALUES(NEW.id,strftime('%Y-%m-%dT%H:%M:%SZ','now')); END;
         CREATE TRIGGER IF NOT EXISTS download_finished_reopen
            AFTER UPDATE OF state ON download_jobs WHEN NEW.state<>'completed'
            BEGIN DELETE FROM download_finished WHERE job_id=NEW.id; END;
         CREATE TRIGGER IF NOT EXISTS download_finished_delete
            AFTER DELETE ON download_jobs
            BEGIN DELETE FROM download_finished WHERE job_id=OLD.id; END;",
    )
    .map_err(err)?;
    for (event, key) in [("INSERT", "NEW"), ("UPDATE", "NEW"), ("DELETE", "OLD")] {
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS download_policy_{event}
            AFTER {event} ON settings WHEN {key}.key='libraryConnectors.v1'
            BEGIN UPDATE download_policy SET version=version+1; END;"
        ))
        .map_err(err)?;
    }
    Ok(())
}

impl Store {
    /// Drop the list entries of downloads that finished more than `days` ago.
    /// Only completed jobs whose import is settled go; failed, cancelled and
    /// interrupted jobs stay for the user to retry or remove. Files and library
    /// records are never touched. `days == 0` means never. Returns how many
    /// entries were removed.
    pub fn clear_finished_download_records(&self, days: u32) -> Result<usize> {
        self.clear_finished_download_records_at(days, chrono::Utc::now())
    }

    pub fn clear_finished_download_records_at(
        &self,
        days: u32,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<usize> {
        if days == 0 {
            return Ok(0);
        }
        let cutoff = (now - chrono::Duration::days(i64::from(days)))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        self.lock_connection()?
            .execute(
                "DELETE FROM download_jobs WHERE state='completed'
                 AND COALESCE((SELECT finished_at FROM download_finished f WHERE f.job_id=download_jobs.id),
                              json_extract(payload,'$.createdAt'),'') < ?1
                 AND NOT EXISTS(SELECT 1 FROM download_imports i WHERE i.job_id=download_jobs.id AND i.done=0)",
                [cutoff],
            )
            .map_err(err)
    }

    /// A cancelled or failed job must not leave a runnable watch behind.
    pub fn defer_download(&self, job: &DownloadJob, watches: &serde_json::Value) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        tx.execute(
            "INSERT INTO settings(key,value) VALUES('soulseekDownloadWatches.v1',?1)
                    ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [encode(watches)?],
        )
        .map_err(err)?;
        if job.state != "waiting_for_source"
            || tx
                .execute(
                    "UPDATE download_jobs SET state=?2,payload=?3 WHERE id=?1
             AND state NOT IN ('completed','failed','cancelled','interrupted')",
                    params![job.id, job.state, encode(job)?],
                )
                .map_err(err)?
                != 1
        {
            return Err("Download no longer eligible for deferral".into());
        }
        tx.commit().map_err(err)
    }

    /// Never infer ownership from an audio basename, or allow two jobs to
    /// claim a batch. Submission includes both configured root identities.
    pub fn begin_transfer(
        &self,
        job: &str,
        batch: &str,
        submission: &str,
        empty: bool,
    ) -> Result<bool> {
        let conn = self.lock_connection()?;
        if empty {
            conn.execute(
                "INSERT OR IGNORE INTO download_transfers(batch,job,submission) VALUES(?1,?2,?3)",
                params![batch, job, submission],
            )
            .map_err(err)?;
        }
        let previous: Option<(String, String)> = conn
            .query_row(
                "SELECT job,submission FROM download_transfers WHERE batch=?1",
                [batch],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        match previous {
            Some((j, s)) if j == job && s == submission => Ok(true),
            Some((j, s))
                if j == job
                    && serde_json::from_str::<serde_json::Value>(&s)
                        .is_ok_and(|s| s["unclaimed"] == true) =>
            {
                Ok(false)
            }
            Some(_) => Err("Transfer ownership changed. Review the retained batch.".into()),
            None => {
                // Record pre-upgrade local presence without ever upgrading it
                // to permission to purge on a subsequent retry.
                let mut record: serde_json::Value =
                    serde_json::from_str(submission).map_err(err)?;
                record["unclaimed"] = true.into();
                conn.execute("INSERT INTO download_transfers(batch,job,submission,issue) VALUES(?1,?2,?3,'unclaimed')",params![batch,job,encode(&record)?]).map_err(err)?;
                Ok(false)
            }
        }
    }
    pub fn bind_transfer(&self, job: &str, batch: &str, evidence: &str) -> Result<()> {
        let conn = self.lock_connection()?;
        if conn.execute("UPDATE download_transfers SET evidence=coalesce(evidence,?1) WHERE batch=?2 AND job=?3 AND survivor IS NULL",params![evidence,batch,job]).map_err(err)?!=1{return Err("Cannot bind transfer to this job".into())}
        Ok(())
    }
    pub fn transfer_submission(&self, batch: &str) -> Result<serde_json::Value> {
        let raw: String = self
            .lock_connection()?
            .query_row(
                "SELECT submission FROM download_transfers WHERE batch=?1",
                [batch],
                |r| r.get(0),
            )
            .map_err(err)?;
        decode(raw)
    }
    /// Never expose local names, peer details or raw I/O errors on the network.
    pub fn transfer_review(&self, job: &str) -> Result<Vec<serde_json::Value>> {
        let conn = self.lock_connection()?;
        let mut stmt=conn.prepare("SELECT batch,evidence IS NOT NULL,survivor IS NOT NULL,step,issue IS NOT NULL FROM download_transfers WHERE job=?1 ORDER BY rowid").map_err(err)?;
        let rows=stmt.query_map([job], |r| {
            let step=r.get::<_,u32>(3)?;
            let status=if step==2 {"purged"} else if r.get::<_,bool>(4)? {"needsReview"} else if r.get::<_,bool>(2)? {"cleanupPending"} else if r.get::<_,bool>(1)? {"retained"} else {"unconfirmed"};
            Ok(serde_json::json!({"batchId":r.get::<_,String>(0)?,"status":status,"retiredCopies":step}))
        }).map_err(err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(err)
    }
    pub fn register_scratch(
        &self,
        batch: &str,
        ticket: &burrata_core::safe_copy::Retirement,
    ) -> Result<()> {
        self.lock_connection()?
            .execute(
                "INSERT INTO download_scratch(batch,ticket) VALUES(?1,?2)",
                params![batch, encode(ticket)?],
            )
            .map_err(err)?;
        Ok(())
    }
    pub fn transfer_scratch(
        &self,
        batch: &str,
    ) -> Result<Vec<burrata_core::safe_copy::Retirement>> {
        let conn = self.lock_connection()?;
        let mut stmt = conn
            .prepare("SELECT ticket FROM download_scratch WHERE batch=?1")
            .map_err(err)?;
        let rows = stmt
            .query_map([batch], |r| r.get::<_, String>(0))
            .map_err(err)?;
        rows.map(|row| decode(row.map_err(err)?)).collect()
    }
    pub fn pending_purges(
        &self,
        job: Option<&str>,
    ) -> Result<Vec<(String, String, String, String, u32)>> {
        let conn = self.lock_connection()?;
        let mut stmt=conn.prepare("SELECT job,batch,evidence,survivor,step FROM download_transfers WHERE survivor IS NOT NULL AND step<2 AND (?1 IS NULL OR job=?1)").map_err(err)?;
        let rows = stmt
            .query_map([job], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(err)
    }
    pub fn checkpoint_purge(&self, batch: &str, step: u32, issue: Option<&str>) -> Result<()> {
        self.lock_connection()?
            .execute(
                "UPDATE download_transfers SET step=max(step,?1),issue=?2 WHERE batch=?3",
                params![step, issue, batch],
            )
            .map_err(err)?;
        Ok(())
    }
    /// The asset, Downloads membership, completion outbox trigger and cleanup
    /// eligibility become visible together. A failed commit leaves the file
    /// journal authoritative, even if an earlier metadata save succeeded.
    pub fn complete_download(&self, job: &DownloadJob, asset: &LocalAsset) -> Result<()> {
        if job.state != "completed" || job.output_path.as_deref() != Some(&asset.path) {
            return Err("Incomplete publication".into());
        }
        burrata_core::safe_copy::durable(Path::new(&asset.path), &asset.hash)?;
        let mut conn = self.lock_connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        Self::complete_in(&tx, job, asset)?;
        tx.commit().map_err(err)
    }

    pub(super) fn complete_in(
        tx: &Transaction<'_>,
        job: &DownloadJob,
        asset: &LocalAsset,
    ) -> Result<()> {
        if job.state != "completed" || job.output_path.as_deref() != Some(&asset.path) {
            return Err("Incomplete publication".into());
        }
        let path = Path::new(&asset.path);
        let binding = &asset.track.provenance["publicationSeal"];
        if !binding.is_null() && *binding != serde_json::json!(burrata_core::safe_copy::seal(path)?)
        {
            return Err("Publication was replaced before registration".into());
        }
        ensure_track(tx, &asset.track)?;
        if tx.execute("INSERT INTO local_assets(id,recording_id,path,hash,payload) VALUES(?1,(SELECT recording_id FROM catalog_listings WHERE id=?2),?3,?4,?5)
            ON CONFLICT(id) DO UPDATE SET payload=excluded.payload WHERE local_assets.path=excluded.path AND local_assets.hash=excluded.hash
            AND json_extract(local_assets.payload,'$.track.provenance.fileRevision') IS json_extract(excluded.payload,'$.track.provenance.fileRevision')",
            params![asset.id,asset.track.id,asset.path,asset.hash,encode(asset)?]).map_err(err)?!=1{return Err("Publication changed before commit".into())}
        promote_track(&tx, &asset.track.id)?;
        ensure_downloads_collection_row(&tx)?;
        add_downloads_track(&tx, &asset.track)?;
        downloads_playlist::append_ordered_download(&tx, &asset.track.id)?;
        if tx.execute("UPDATE download_jobs SET state='completed',payload=?2 WHERE id=?1 AND state<>'completed'",params![job.id,encode(job)?]).map_err(err)?!=1{return Err("Download already completed or missing".into())}
        if let Some(burrata_core::models::CandidateSource::Soulseek {
            batch_id: Some(batch),
            ..
        }) = &job.candidate.source
        {
            // Exports have two intended assets. Only the preserved source
            // may replace the retained transfer, even for an MP3 input.
            let source =
                if job.output_profile == "mp3" && asset.track.provenance["exportJobId"] == job.id {
                    let id = asset.track.provenance["derivedFromAssetId"]
                        .as_str()
                        .ok_or("Missing export source")?;
                    let raw: String = tx
                        .query_row("SELECT payload FROM local_assets WHERE id=?1", [id], |r| {
                            r.get(0)
                        })
                        .map_err(err)?;
                    Some(decode::<LocalAsset>(raw)?)
                } else {
                    None
                };
            let preserved = source.as_ref().unwrap_or(asset);
            if (job.output_profile == "source" || source.is_some())
                && preserved.track.provenance["publicationJobId"] == job.id
                && preserved.track.provenance["derivedFromAssetId"].is_null()
                && job.chapter_ids.as_ref().is_none_or(Vec::is_empty)
            {
                if let Ok(seal) = burrata_core::safe_copy::seal(Path::new(&preserved.path)) {
                    let survivor =
                        encode(&(&preserved.id, &preserved.path, &preserved.hash, seal))?;
                    tx.execute("UPDATE download_transfers SET survivor=?1 WHERE job=?2 AND batch=?3 AND evidence IS NOT NULL AND survivor IS NULL",params![survivor,job.id,batch]).map_err(err)?;
                }
            }
        }
        // Reject a name swap between the asset write and the import trigger.
        if !binding.is_null() {
            let actual = encode(&burrata_core::safe_copy::seal(path)?)?;
            if *binding != serde_json::from_str::<serde_json::Value>(&actual).map_err(err)? ||
                tx.query_row("SELECT EXISTS(SELECT 1 FROM download_bindings WHERE job_id=?1 AND seal IS NOT ?2)",params![job.id,actual], |row|row.get::<_,bool>(0)).map_err(err)? {
                return Err("Publication identity changed during completion".into());
            }
        }
        Ok(())
    }

    /// Capture disposition before filesystem publication, including the
    /// process-death window before the completion trigger can run.
    pub fn pin_download_policy(&self, id: &str) -> Result<()> {
        self.lock_connection()?.execute("INSERT OR IGNORE INTO download_intentions(job_id,version,settings)
            SELECT ?1,version,(SELECT value FROM settings WHERE key='libraryConnectors.v1') FROM download_policy",[id]).map_err(err)?;
        Ok(())
    }

    /// Connection-local triggers: only the host running the connector queues
    /// work. A completion and the ownership snapshot commit in one statement.
    pub fn enable_download_imports(&self) -> Result<()> {
        let conn = self.lock_connection()?;
        conn.create_scalar_function(
            "download_seal",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            |ctx| {
                let path = ctx.get::<String>(0)?;
                Ok(burrata_core::safe_copy::seal(Path::new(&path))
                    .ok()
                    .and_then(|s| serde_json::to_string(&s).ok()))
            },
        )
        .map_err(err)?;
        for (name, event) in [("created", "INSERT"), ("finished", "UPDATE OF state")] {
            conn.execute_batch(&format!("CREATE TEMP TRIGGER IF NOT EXISTS import_{name}
              AFTER {event} ON download_jobs WHEN NEW.state='completed'
               AND json_extract(NEW.payload,'$.outputPath') IS NOT NULL
              BEGIN
                INSERT OR IGNORE INTO download_bindings(job_id,version,seal,settings)
                SELECT NEW.id,coalesce(intent.version,p.version),download_seal(json_extract(NEW.payload,'$.outputPath')),
                    CASE WHEN intent.job_id IS NULL THEN (SELECT value FROM settings WHERE key='libraryConnectors.v1') ELSE intent.settings END
                    FROM download_policy p LEFT JOIN download_intentions intent ON intent.job_id=NEW.id
                    WHERE NOT EXISTS(SELECT 1 FROM download_imports WHERE job_id=NEW.id);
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
        self.lock_connection()?.query_row("SELECT source,asset_id,digest,attempt,done,b.seal,coalesce(b.version=p.version,0),b.settings
            FROM download_imports i LEFT JOIN download_bindings b ON b.job_id=i.job_id CROSS JOIN download_policy p WHERE i.job_id=?1",[id],|r|{
            Ok(serde_json::json!({"source":r.get::<_,String>(0)?,"asset":r.get::<_,Option<String>>(1)?,
            "hash":r.get::<_,Option<String>>(2)?,"attempt":r.get::<_,Option<String>>(3)?,"done":r.get::<_,bool>(4)?,
                "seal":r.get::<_,Option<String>>(5)?.and_then(|v|serde_json::from_str::<serde_json::Value>(&v).ok()),
                "current":r.get::<_,bool>(6)?,"settings":r.get::<_,Option<String>>(7)?}))
        }).optional().map_err(err)
    }

    /// Whether a finished download of this asset is still waiting to be handed
    /// to the library connector. Its bytes are sealed for that handoff, so
    /// nothing may rewrite the file until the import is done.
    pub fn asset_has_pending_download_import(&self, asset_id: &str) -> Result<bool> {
        self.lock_connection()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM download_imports WHERE asset_id=?1 AND done=0)",
                [asset_id],
                |r| r.get(0),
            )
            .map_err(err)
    }

    /// Let a finished download whose handoff ended without importing it be handed off again:
    /// forget the failed attempt so the next handoff starts from the file. Never touches a
    /// download that was imported (`done`).
    pub fn reset_download_import(&self, job_id: &str) -> Result<()> {
        self.lock_connection()?
            .execute(
                "UPDATE download_imports SET attempt=NULL WHERE job_id=?1 AND done=0",
                params![job_id],
            )
            .map_err(err)?;
        Ok(())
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
    fn stale_retry_cannot_replace_a_new_generation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("jobs.sqlite")).unwrap();
        let old:DownloadJob=serde_json::from_value(serde_json::json!({"id":"retry","state":"failed","progress":0.0,"outputProfile":"source","createdAt":"","candidate":burrata_core::models::Candidate::default(),"track":Track{id:"fixture:one".into(),provider:"fixture".into(),provider_id:"one".into(),..Default::default()}})).unwrap();
        store.save_job(&old).unwrap();
        let mut new = old.clone();
        new.state = "queued".into();
        store.admit_retry(&old, &new).unwrap();
        new.state = "completed".into();
        store.save_job(&new).unwrap();
        assert!(store.admit_retry(&old, &old).is_err());
        assert_eq!(store.get_job("retry").unwrap().state, "completed");
    }
    #[test]
    fn a_download_waiting_for_import_blocks_rewriting_its_asset() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("imports.sqlite")).unwrap();
        assert!(!store.asset_has_pending_download_import("asset-1").unwrap());
        {
            let conn = store.lock_connection().unwrap();
            conn.execute(
                "INSERT INTO download_imports(job_id,source,asset_id,digest) VALUES('job-1','/x.mp3','asset-1','h')",
                [],
            )
            .unwrap();
        }
        assert!(store.asset_has_pending_download_import("asset-1").unwrap());
        assert!(!store.asset_has_pending_download_import("asset-2").unwrap());
        store
            .lock_connection()
            .unwrap()
            .execute("UPDATE download_imports SET done=1", [])
            .unwrap();
        assert!(!store.asset_has_pending_download_import("asset-1").unwrap());
    }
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
