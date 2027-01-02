//! Database size maintenance: playlist snapshot retention and compression, provider-cache
//! expiry and size cap, and the owner-triggered compaction (VACUUM).
//!
//! Nothing here runs VACUUM on its own. Snapshot and cache pruning only delete rows that are
//! regenerable or beyond the owner's retention choice; the newest copy of every mirrored
//! playlist, and the copy matching the current mirror file, are always kept.
use super::*;
use std::io::{Read, Write};

const SNAPSHOT_PREFIX: &str = "playlistSnapshot.v1.";
const COMPRESS_MIN_BYTES: usize = 4096;
const MAX_SNAPSHOT_BYTES: u64 = 256 * 1024 * 1024;
pub const SNAPSHOT_MARKER: &str = "playlistSnapshotStorage.v3";
const LEGACY_KEY: &str = "playlistSnapshotLegacy.v1";
pub const CACHE_MAINTENANCE_KEY: &str = "cacheMaintenance.v1";
pub const DEFAULT_PROVIDER_CACHE_MAX_BYTES: u64 = 128 * 1024 * 1024;
const PERMANENT: &str = "9999-12-31T23:59:59Z";
const CACHE_MAINTENANCE_INTERVAL_SECONDS: i64 = 24 * 60 * 60;
const MAINTENANCE_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);
const ANALYSIS_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);
const ANALYSIS_PRUNE_BATCH: usize = 64;

/// Replace a large `contents` string by `contentsZ` (base64 of deflate). Small snapshots and
/// snapshots already compressed are returned unchanged.
pub fn encode_playlist_snapshot(value: &serde_json::Value) -> Result<serde_json::Value> {
    let Some(contents) = value
        .get("contents")
        .and_then(serde_json::Value::as_str)
        .filter(|contents| contents.len() >= COMPRESS_MIN_BYTES)
    else {
        return Ok(value.clone());
    };
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(contents.as_bytes()).map_err(err)?;
    let packed = encoder.finish().map_err(err)?;
    use base64::Engine;
    let mut out = value.clone();
    let object = out.as_object_mut().ok_or("Invalid playlist snapshot")?;
    object.remove("contents");
    object.insert(
        "contentsZ".into(),
        serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode(packed)),
    );
    Ok(out)
}

/// Inverse of [`encode_playlist_snapshot`]; plain snapshots pass through.
pub fn decode_playlist_snapshot(mut value: serde_json::Value) -> Result<serde_json::Value> {
    let Some(packed) = value
        .get("contentsZ")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(value);
    };
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(packed)
        .map_err(|_| "Invalid compressed playlist snapshot")?;
    let mut text = String::new();
    flate2::read::DeflateDecoder::new(bytes.as_slice())
        .take(MAX_SNAPSHOT_BYTES)
        .read_to_string(&mut text)
        .map_err(|_| "Invalid compressed playlist snapshot")?;
    let object = value.as_object_mut().ok_or("Invalid playlist snapshot")?;
    object.remove("contentsZ");
    object.insert("contents".into(), serde_json::Value::String(text));
    Ok(value)
}

/// How a retention pass runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotRun {
    /// Also remove snapshots that predate retention (explicit owner request only).
    pub prune_legacy: bool,
    pub dry_run: bool,
    /// Count rows and bytes before/after (scans every snapshot row; skip on the hot path).
    pub measure: bool,
}
impl Default for SnapshotRun {
    fn default() -> Self {
        Self {
            prune_legacy: false,
            dry_run: false,
            measure: false,
        }
    }
}

static STATUS: std::sync::Mutex<Option<serde_json::Value>> = std::sync::Mutex::new(None);
fn set_status(value: serde_json::Value) {
    if let Ok(mut status) = STATUS.lock() {
        *status = Some(value);
    }
}
/// Background maintenance progress, or `None` when nothing is pending or running.
pub fn maintenance_status() -> Option<serde_json::Value> {
    STATUS
        .lock()
        .ok()
        .and_then(|status| status.clone())
        .filter(|value| value["state"] != "idle")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMaintenanceReport {
    pub owners: usize,
    pub snapshots_before: usize,
    pub snapshots_after: usize,
    pub rows_deleted: usize,
    pub rows_compressed: usize,
    /// Snapshots that predate retention and are kept until the owner asks to prune them.
    pub legacy_kept: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CachePruneReport {
    pub expired_deleted: usize,
    pub evicted: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactOptions {
    #[serde(default = "yes")]
    pub prune_caches: bool,
    #[serde(default = "yes")]
    pub vacuum: bool,
    #[serde(default)]
    pub dry_run: bool,
    /// Also remove playlist snapshots older than the retention choice (the history that existed
    /// before retention was introduced). Off unless the owner asks.
    #[serde(default)]
    pub prune_snapshot_history: bool,
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSizeReport {
    pub file_bytes: u64,
    pub free_bytes_in_file: u64,
    pub provider_cache_bytes: u64,
    pub playlist_snapshot_bytes: u64,
    pub catalog_listing_rows_not_in_library: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactReport {
    pub dry_run: bool,
    pub before: DatabaseSizeReport,
    pub after: DatabaseSizeReport,
    pub cache: CachePruneReport,
    /// With `pruneSnapshotHistory`: what was (or, in a dry run, would be) removed.
    pub snapshots: Option<SnapshotMaintenanceReport>,
    pub vacuumed: bool,
    /// A VACUUM rewrites the database and needs about this much free disk space.
    pub vacuum_needs_free_bytes: u64,
}

fn ref_key_and_revision(entry: &serde_json::Value) -> Option<(String, Option<String>)> {
    match entry {
        serde_json::Value::String(key) => Some((key.clone(), None)),
        serde_json::Value::Object(map) => Some((
            map.get("key")?.as_str()?.to_owned(),
            map.get("revision")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        )),
        _ => None,
    }
}

impl Store {
    /// The owner's retention choice: `(history on, copies to keep per playlist)`.
    pub fn playlist_snapshot_retention(&self) -> usize {
        match self.settings() {
            Ok(settings) if !settings.playlist_snapshot_history => 1,
            Ok(settings) => usize::from(settings.playlist_snapshot_keep).clamp(1, 100),
            Err(_) => 20,
        }
    }

    /// Apply the retention choice to playlist snapshots: keep the newest `keep` per playlist
    /// (plus the copy that matches the current mirror file). Snapshots that existed when this
    /// feature first ran ("legacy") are never removed unless `run.prune_legacy` is set, which only
    /// the owner's explicit `pruneSnapshotHistory` request does. One transaction; idempotent.
    pub fn maintain_playlist_snapshots(
        &self,
        keep: usize,
        run: SnapshotRun,
    ) -> Result<SnapshotMaintenanceReport> {
        let keep = keep.clamp(1, 100);
        let conn = self.lock_connection()?;
        let tx = conn.unchecked_transaction().map_err(err)?;
        let mut report = SnapshotMaintenanceReport::default();
        let totals = |tx: &rusqlite::Transaction<'_>| -> Result<(usize, u64)> {
            tx.query_row(
                "SELECT COUNT(*),COALESCE(SUM(length(value)),0) FROM settings WHERE key GLOB 'playlistSnapshot.v1.*'",
                [],
                |row| Ok((row.get::<_, i64>(0)? as usize, row.get::<_, i64>(1)? as u64)),
            )
            .map_err(err)
        };
        if run.measure {
            (report.snapshots_before, report.bytes_before) = totals(&tx)?;
        }

        // Legacy snapshots: everything that exists the first time retention runs.
        let legacy_raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key=?1",
                [LEGACY_KEY],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        let mut legacy: std::collections::HashSet<String> = match legacy_raw {
            Some(raw) => decode::<serde_json::Value>(raw)?["keys"]
                .as_array()
                .map(|keys| {
                    keys.iter()
                        .filter_map(|key| key.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            None => {
                let keys: Vec<String> = {
                    let mut stmt = tx
                        .prepare("SELECT key FROM settings WHERE key GLOB 'playlistSnapshot.v1.*'")
                        .map_err(err)?;
                    let rows = stmt
                        .query_map([], |row| row.get::<_, String>(0))
                        .map_err(err)?;
                    rows.collect::<std::result::Result<_, _>>().map_err(err)?
                };
                if !run.dry_run {
                    tx.execute(
                        "INSERT INTO settings(key,value) VALUES(?1,?2)",
                        params![LEGACY_KEY, encode(&serde_json::json!({"keys": keys}))?],
                    )
                    .map_err(err)?;
                }
                keys.into_iter().collect()
            }
        };
        if run.prune_legacy {
            legacy.clear();
        }
        report.legacy_kept = legacy.len();

        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key='playlistSync.v1'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        let mut live = std::collections::HashSet::<String>::new();
        let mut removed = Vec::<String>::new();
        if let Some(raw) = raw {
            let mut state: serde_json::Value = decode(raw)?;
            let current: std::collections::HashMap<String, String> = state
                .get("mirrorHashes")
                .and_then(serde_json::Value::as_object)
                .map(|hashes| {
                    hashes
                        .iter()
                        .filter_map(|(owner, hash)| {
                            Some((owner.clone(), hash.as_str()?.to_owned()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut changed = false;
            if let Some(refs) = state
                .get_mut("mirrorSnapshotRefs")
                .and_then(serde_json::Value::as_object_mut)
            {
                report.owners = refs.len();
                for (owner, list) in refs.iter_mut() {
                    let Some(entries) = list.as_array() else {
                        continue;
                    };
                    let parsed: Vec<_> = entries.iter().filter_map(ref_key_and_revision).collect();
                    let eligible: Vec<usize> = parsed
                        .iter()
                        .enumerate()
                        .filter(|(_, (key, _))| !legacy.contains(key))
                        .map(|(index, _)| index)
                        .collect();
                    if parsed.len() != entries.len() || eligible.len() <= keep {
                        live.extend(parsed.into_iter().map(|(key, _)| key));
                        continue;
                    }
                    let mut keep_index: std::collections::BTreeSet<usize> = parsed
                        .iter()
                        .enumerate()
                        .filter(|(_, (key, _))| legacy.contains(key))
                        .map(|(index, _)| index)
                        .collect();
                    keep_index.extend(eligible[eligible.len() - keep..].iter().copied());
                    if let Some(current) = current.get(owner) {
                        for (index, (key, revision)) in parsed.iter().enumerate() {
                            let revision = match revision {
                                Some(revision) => Some(revision.clone()),
                                None => tx
                                    .query_row(
                                        "SELECT json_extract(value,'$.revision') FROM settings WHERE key=?1",
                                        [key],
                                        |row| row.get::<_, Option<String>>(0),
                                    )
                                    .optional()
                                    .map_err(err)?
                                    .flatten(),
                            };
                            if revision.as_deref() == Some(current.as_str()) {
                                keep_index.insert(index);
                            }
                        }
                    }
                    let mut retained = Vec::new();
                    for (index, entry) in entries.iter().enumerate() {
                        if keep_index.contains(&index) {
                            live.insert(parsed[index].0.clone());
                            retained.push(entry.clone());
                        } else {
                            removed.push(parsed[index].0.clone());
                        }
                    }
                    *list = serde_json::Value::Array(retained);
                    changed = true;
                }
            }
            if changed && !run.dry_run {
                tx.execute(
                    "UPDATE settings SET value=?1 WHERE key='playlistSync.v1'",
                    [encode(&state)?],
                )
                .map_err(err)?;
            }
        }
        for key in removed.iter().filter(|key| !live.contains(*key)) {
            if !key.starts_with(SNAPSHOT_PREFIX) {
                continue;
            }
            if run.dry_run {
                report.rows_deleted += 1;
            } else {
                report.rows_deleted += tx
                    .execute("DELETE FROM settings WHERE key=?1", [key])
                    .map_err(err)?;
            }
        }
        if run.prune_legacy && !run.dry_run {
            tx.execute(
                "UPDATE settings SET value=?2 WHERE key=?1",
                params![
                    LEGACY_KEY,
                    encode(&serde_json::json!({"keys": [], "confirmed": true}))?
                ],
            )
            .map_err(err)?;
        }
        if run.measure && !run.dry_run {
            (report.snapshots_after, report.bytes_after) = totals(&tx)?;
        }
        tx.commit().map_err(err)?;
        Ok(report)
    }

    /// Compress up to `limit` plain snapshot rows (lossless). Returns how many rows still need it.
    pub fn compress_playlist_snapshots_batch(&self, limit: usize) -> Result<usize> {
        let conn = self.lock_connection()?;
        let tx = conn.unchecked_transaction().map_err(err)?;
        let plain: Vec<String> = {
            let mut stmt = tx
                .prepare(
                    // The encoder compresses on the byte length of the `contents` text, so select on exactly that:
                    // a row whose JSON is long but whose contents are short would never change and would be
                    // selected again by every batch.
                    "SELECT key FROM settings WHERE key GLOB 'playlistSnapshot.v1.*' AND substr(value,1,200) NOT LIKE '%\"contentsZ\"%' AND value LIKE '%\"contents\":%'
                     AND CASE WHEN json_valid(value) AND json_type(value,'$.contents')='text'
                         THEN length(CAST(json_extract(value,'$.contents') AS BLOB))>=?1 ELSE 0 END LIMIT ?2",
                )
                .map_err(err)?;
            let rows = stmt
                .query_map(params![COMPRESS_MIN_BYTES as i64, limit as i64], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let mut changed = 0usize;
        for key in &plain {
            let raw: String = tx
                .query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
                    row.get(0)
                })
                .map_err(err)?;
            let value: serde_json::Value = decode(raw)?;
            let packed = encode_playlist_snapshot(&value)?;
            if packed != value {
                tx.execute(
                    "UPDATE settings SET value=?1 WHERE key=?2",
                    params![encode(&packed)?, key],
                )
                .map_err(err)?;
                changed += 1;
            }
        }
        tx.commit().map_err(err)?;
        // A full batch that changed nothing cannot make progress by running again.
        Ok(if plain.len() < limit || changed == 0 {
            0
        } else {
            plain.len()
        })
    }

    /// Delete expired provider-cache rows, then evict the soonest-expiring rows (permanent rows
    /// last, `library.*` namespaces never) until the cache fits `max_bytes`.
    pub fn prune_provider_cache(&self, max_bytes: u64) -> Result<CachePruneReport> {
        // Payload sizes are UTF-8 bytes (SQLite `length(TEXT)` counts characters, which undercounts
        // non-ASCII metadata against a byte budget). The live total is read once; what is removed is
        // subtracted as it goes instead of scanning every payload again.
        const BYTES: &str = "COALESCE(SUM(length(CAST(payload AS BLOB))),0)";
        // A guest listing a playlist or queue names is no cache while it does.
        let kept = format!(
            "(namespace='{}' AND {})",
            super::GUEST_CATALOG_TRACKS,
            super::GUEST_PINNED
        );
        let expired = format!(
            "expires_at<=?1 AND expires_at<>?2 AND (namespace NOT LIKE 'library.%' OR namespace=?3)
             AND NOT {kept}"
        );
        const BATCH: usize = 500;
        let conn = self.lock_connection()?;
        let tx = conn.unchecked_transaction().map_err(err)?;
        let now = chrono::Utc::now().to_rfc3339();
        let bytes_before = tx
            .query_row(&format!("SELECT {BYTES} FROM provider_cache"), [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|bytes| bytes as u64)
            .map_err(err)?;
        let mut report = CachePruneReport {
            bytes_before,
            ..Default::default()
        };
        let expired_bytes = tx
            .query_row(
                &format!("SELECT {BYTES} FROM provider_cache WHERE {expired}"),
                params![now, PERMANENT, super::ai_match::SOULSEEK_QUESTIONS],
                |row| row.get::<_, i64>(0),
            )
            .map(|bytes| bytes as u64)
            .map_err(err)?;
        report.expired_deleted = tx
            .execute(
                &format!("DELETE FROM provider_cache WHERE {expired}"),
                params![now, PERMANENT, super::ai_match::SOULSEEK_QUESTIONS],
            )
            .map_err(err)?;
        let mut size = bytes_before.saturating_sub(expired_bytes);
        if size > max_bytes {
            let target = max_bytes / 10 * 9;
            // Evict in bounded batches, soonest-expiring first; deleted rows drop out of the next batch.
            while size > target {
                let victims: Vec<(String, String, u64)> = {
                    let mut stmt = tx
                        .prepare_cached(&format!(
                            "SELECT namespace,key,length(CAST(payload AS BLOB)) FROM provider_cache WHERE namespace NOT LIKE 'library.%' AND namespace<>?3 AND NOT {kept} ORDER BY expires_at=?1, expires_at LIMIT ?2"
                        ))
                        .map_err(err)?;
                    let rows = stmt
                        .query_map(
                            params![PERMANENT, BATCH as i64, super::ai_match::NOTHING],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u64)),
                        )
                        .map_err(err)?;
                    rows.collect::<std::result::Result<_, _>>().map_err(err)?
                };
                if victims.is_empty() {
                    break;
                }
                for (namespace, key, bytes) in victims {
                    if size <= target {
                        break;
                    }
                    report.evicted += tx
                        .execute(
                            "DELETE FROM provider_cache WHERE namespace=?1 AND key=?2",
                            params![namespace, key],
                        )
                        .map_err(err)?;
                    size = size.saturating_sub(bytes);
                }
            }
        }
        report.bytes_after = size;
        tx.commit().map_err(err)?;
        Ok(report)
    }

    /// Evict the least recently used evictable analyses, at most `limit` in one short
    /// transaction. Returns whether the cache is still above its budget.
    pub fn prune_analysis_cache_batch(&self, limit: usize) -> Result<bool> {
        // The usual answer comes from a reader and never waits for a write.
        if analysis_cache_within_budget(&*self.lock_read_connection()?)? {
            return Ok(false);
        }
        let conn = self.lock_connection()?;
        let tx = conn.unchecked_transaction().map_err(err)?;
        let mut evicted = 0;
        while evicted < limit && !analysis_cache_within_budget(&tx)? {
            let deleted = tx
                .execute(
                    "DELETE FROM analysis_cache_records WHERE (namespace,cache_key) IN
                     (SELECT namespace,cache_key FROM analysis_cache_records WHERE protected=0
                      ORDER BY last_used_at ASC,updated_at ASC LIMIT 1)",
                    [],
                )
                .map_err(err)?;
            if deleted == 0 {
                break;
            }
            evicted += deleted;
        }
        let over = evicted > 0 && !analysis_cache_within_budget(&tx)?;
        tx.commit().map_err(err)?;
        Ok(over)
    }

    /// Low-priority housekeeping after the app is ready: lossless compression of existing
    /// playlist snapshots in small batches, then the daily provider-cache prune. Never runs
    /// inside store opening. While the store stays open, the analysis cache is checked every
    /// hour: songs that leave the library can put it over its budget at any time. Progress is visible through [`maintenance_status`].
    pub fn spawn_background_maintenance(self: &std::sync::Arc<Self>, delay: std::time::Duration) {
        // A weak handle: the sleeping worker must not keep a stopped daemon's database open.
        let store = std::sync::Arc::downgrade(self);
        set_status(serde_json::json!({"task":"playlistSnapshots","state":"pending"}));
        let _ = std::thread::Builder::new()
            .name("burrata-maintenance".into())
            .spawn(move || {
                std::thread::sleep(delay);
                match store.upgrade() {
                    Some(store) => store.run_background_maintenance(),
                    None => return,
                }
                loop {
                    let pause = match store
                        .upgrade()
                        .map(|store| store.prune_analysis_cache_batch(ANALYSIS_PRUNE_BATCH))
                    {
                        Some(Ok(true)) => MAINTENANCE_PAUSE,
                        Some(_) => ANALYSIS_CHECK_INTERVAL,
                        None => return,
                    };
                    std::thread::sleep(pause);
                }
            });
    }

    pub fn run_background_maintenance(&self) {
        let pause = MAINTENANCE_PAUSE;
        if self
            .read_json_preference_raw(SNAPSHOT_MARKER)
            .ok()
            .flatten()
            .is_none()
        {
            set_status(serde_json::json!({"task":"playlistSnapshots","state":"compressing"}));
            let mut batches = 0u32;
            loop {
                match self.compress_playlist_snapshots_batch(8) {
                    Ok(0) => break,
                    Ok(left) => {
                        batches += 1;
                        set_status(
                            serde_json::json!({"task":"playlistSnapshots","state":"compressing","batches":batches,"moreRemaining":left}),
                        );
                        std::thread::sleep(pause);
                    }
                    Err(error) => {
                        eprintln!("[maintenance] snapshot compression failed: {error}");
                        set_status(
                            serde_json::json!({"task":"playlistSnapshots","state":"failed"}),
                        );
                        return;
                    }
                }
            }
            let _ =
                self.set_json_preference(SNAPSHOT_MARKER, &serde_json::json!({"compressed": true}));
            // Record which snapshots predate retention so they are never removed on their own.
            let _ = self.maintain_playlist_snapshots(
                self.playlist_snapshot_retention(),
                SnapshotRun::default(),
            );
        }
        loop {
            match self.prune_analysis_cache_batch(ANALYSIS_PRUNE_BATCH) {
                Ok(true) => std::thread::sleep(pause),
                Ok(false) => break,
                Err(error) => {
                    eprintln!("[maintenance] analysis cache pruning failed: {error}");
                    break;
                }
            }
        }
        let now = chrono::Utc::now().timestamp();
        let last = self
            .get_json_preference(CACHE_MAINTENANCE_KEY)
            .ok()
            .flatten()
            .and_then(|value| value["at"].as_i64())
            .unwrap_or(0);
        if now - last >= CACHE_MAINTENANCE_INTERVAL_SECONDS {
            set_status(serde_json::json!({"task":"providerCache","state":"pruning"}));
            if let Err(error) = self.drop_unused_guest_rows() {
                eprintln!("[maintenance] guest song cleanup failed: {error}");
            }
            if let Err(error) = self.prune_provider_cache(DEFAULT_PROVIDER_CACHE_MAX_BYTES) {
                eprintln!("[maintenance] provider cache pruning failed: {error}");
            } else {
                let _ = self
                    .set_json_preference(CACHE_MAINTENANCE_KEY, &serde_json::json!({"at": now}));
            }
        }
        set_status(serde_json::json!({"state":"idle"}));
    }

    pub fn database_size_report(&self) -> Result<DatabaseSizeReport> {
        let conn = self.lock_read_connection()?;
        let pragma = |name: &str| -> Result<u64> {
            conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0))
                .map(|value| value.max(0) as u64)
                .map_err(err)
        };
        let page_size = pragma("page_size")?;
        let scalar = |sql: &str| -> u64 {
            conn.query_row(sql, [], |row| row.get::<_, i64>(0))
                .map(|value| value.max(0) as u64)
                .unwrap_or(0)
        };
        Ok(DatabaseSizeReport {
            file_bytes: pragma("page_count")? * page_size,
            free_bytes_in_file: pragma("freelist_count")? * page_size,
            provider_cache_bytes: scalar(
                "SELECT COALESCE(SUM(length(payload)),0) FROM provider_cache",
            ),
            playlist_snapshot_bytes: scalar(
                "SELECT COALESCE(SUM(length(value)),0) FROM settings WHERE key GLOB 'playlistSnapshot.v1.*'",
            ),
            catalog_listing_rows_not_in_library: scalar(
                "SELECT COUNT(*) FROM catalog_listings WHERE in_library=0",
            ),
        })
    }

    /// Owner-triggered compaction: prune caches, then rewrite the database file (VACUUM) so the
    /// space freed by earlier pruning is returned to the disk.
    pub fn compact_database(&self, options: CompactOptions) -> Result<CompactReport> {
        let before = self.database_size_report()?;
        let mut report = CompactReport {
            dry_run: options.dry_run,
            before: before.clone(),
            vacuum_needs_free_bytes: before.file_bytes.saturating_sub(before.free_bytes_in_file),
            ..Default::default()
        };
        let snapshot_run = SnapshotRun {
            prune_legacy: true,
            dry_run: options.dry_run,
            measure: true,
        };
        if options.dry_run {
            if options.prune_snapshot_history {
                report.snapshots = Some(self.maintain_playlist_snapshots(
                    self.playlist_snapshot_retention(),
                    snapshot_run,
                )?);
            }
            report.after = before;
            return Ok(report);
        }
        if options.prune_snapshot_history {
            report.snapshots = Some(
                self.maintain_playlist_snapshots(self.playlist_snapshot_retention(), snapshot_run)?,
            );
        }
        if options.prune_caches {
            while self.prune_analysis_cache_batch(ANALYSIS_PRUNE_BATCH)? {}
            self.drop_unused_guest_rows()?;
            report.cache = self.prune_provider_cache(DEFAULT_PROVIDER_CACHE_MAX_BYTES)?;
        }
        if options.vacuum {
            let conn = self.lock_connection()?;
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(err)?;
            conn.execute_batch("VACUUM;").map_err(err)?;
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(err)?;
            report.vacuumed = true;
        }
        report.after = self.database_size_report()?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("library.sqlite"),
            std::sync::Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        (dir, store)
    }

    /// Audit 13: records whose songs left the library count against the budget
    /// although no analysis is ever written again.
    #[test]
    fn released_analyses_return_within_budget_without_another_write() {
        const RELEASED: i64 = ANALYSIS_CACHE_MAX_RECORDS + 1_000;
        let (_dir, store) = store();
        {
            let conn = store.lock_connection().unwrap();
            conn.execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1)
                 INSERT INTO analysis_cache_records(namespace,cache_key,payload,payload_bytes,updated_at,last_used_at,protected)
                 SELECT 'live-analysis-v1',printf('%064d',i),'1',1,printf('%010d',i),printf('%010d',i),1 FROM n",
                [RELEASED],
            )
            .unwrap();
            conn.execute("UPDATE analysis_cache_records SET protected=0", [])
                .unwrap();
        }
        let records = || -> i64 {
            store
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT records FROM analysis_cache_usage WHERE protected=0",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(records(), RELEASED);
        // A foreground write does not pay for the whole backlog.
        store
            .write_analysis_cache_record(
                "live-analysis-v1",
                &"f".repeat(64),
                &serde_json::json!(1),
                None,
            )
            .unwrap();
        assert!(
            records() > ANALYSIS_CACHE_MAX_RECORDS + 500,
            "{}",
            records()
        );
        store.run_background_maintenance();
        assert_eq!(records(), ANALYSIS_CACHE_MAX_RECORDS);
        // The oldest went first.
        assert!(store
            .read_analysis_cache_record("live-analysis-v1", &format!("{:064}", 1))
            .unwrap()
            .is_none());
        assert!(store
            .read_analysis_cache_record("live-analysis-v1", &format!("{RELEASED:064}"))
            .unwrap()
            .is_some());
    }

    fn snapshot_key(n: usize) -> String {
        format!("{SNAPSHOT_PREFIX}{n:064x}")
    }

    fn seed(store: &Store, owners: &[(&str, usize)]) {
        let mut refs = serde_json::Map::new();
        let mut hashes = serde_json::Map::new();
        let mut n = 0;
        for (owner, count) in owners {
            let mut list = Vec::new();
            for i in 0..*count {
                n += 1;
                let contents = format!(
                    "#EXTM3U\n{}\n",
                    format!("#EXTINF:1,{owner} {i}\n").repeat(400)
                );
                let revision = format!("rev-{owner}-{i}");
                store
                    .set_json_preference(
                        &snapshot_key(n),
                        &serde_json::json!({"revision": revision, "capturedAt": "2026-01-01T00:00:00Z", "contents": contents}),
                    )
                    .unwrap();
                list.push(serde_json::json!({"key": snapshot_key(n), "revision": revision}));
            }
            refs.insert((*owner).into(), serde_json::Value::Array(list));
            hashes.insert((*owner).into(), serde_json::json!(format!("rev-{owner}-0")));
        }
        store
            .set_json_preference(
                "playlistSync.v1",
                &serde_json::json!({"sources": {}, "mirrorHashes": hashes, "mirrorSnapshotRefs": refs}),
            )
            .unwrap();
    }

    #[test]
    fn snapshot_codec_round_trips_and_leaves_small_rows_alone() {
        let big =
            serde_json::json!({"revision":"r","capturedAt":"t","contents":"line\n".repeat(5000)});
        let packed = encode_playlist_snapshot(&big).unwrap();
        assert!(packed.get("contents").is_none());
        assert!(packed["contentsZ"].as_str().unwrap().len() < 2000);
        assert_eq!(decode_playlist_snapshot(packed).unwrap(), big);
        let small = serde_json::json!({"revision":"r","contents":"x"});
        assert_eq!(encode_playlist_snapshot(&small).unwrap(), small);
        assert_eq!(decode_playlist_snapshot(small.clone()).unwrap(), small);
    }

    #[test]
    fn migration_keeps_newest_and_current_copy_and_is_idempotent() {
        let (_dir, store) = store();
        seed(&store, &[("history", 30), ("favorites", 3)]);
        let report = store
            .maintain_playlist_snapshots(
                5,
                SnapshotRun {
                    prune_legacy: true,
                    dry_run: false,
                    measure: true,
                },
            )
            .unwrap();
        assert_eq!(report.snapshots_before, 33);
        // 5 newest of history + the current copy (index 0) + all 3 of favorites.
        assert_eq!(report.snapshots_after, 9);
        assert_eq!(report.rows_deleted, 24);
        let state = store.playlist_sync_state().unwrap().unwrap();
        let history = state["mirrorSnapshots"]["history"].as_array().unwrap();
        assert_eq!(history.len(), 6);
        assert_eq!(history[0]["revision"], "rev-history-0");
        assert!(history[0]["contents"]
            .as_str()
            .unwrap()
            .starts_with("#EXTM3U"));
        assert_eq!(history.last().unwrap()["revision"], "rev-history-29");
        let again = store
            .maintain_playlist_snapshots(
                5,
                SnapshotRun {
                    prune_legacy: true,
                    dry_run: false,
                    measure: true,
                },
            )
            .unwrap();
        assert_eq!((again.rows_deleted, again.rows_compressed), (0, 0));
        assert_eq!(again.bytes_before, again.bytes_after);
    }

    #[test]
    fn retention_never_removes_legacy_snapshots_until_asked() {
        let (_dir, store) = store();
        seed(&store, &[("history", 12)]);
        // First retention pass records the 12 existing snapshots as legacy and removes nothing.
        let first = store
            .maintain_playlist_snapshots(3, SnapshotRun::default())
            .unwrap();
        assert_eq!((first.rows_deleted, first.legacy_kept), (0, 12));
        // New snapshots from now on are subject to keep-N.
        let mut state = store
            .get_json_preference("playlistSync.v1")
            .unwrap()
            .unwrap();
        for i in 0..5 {
            let key = snapshot_key(1000 + i);
            store
                .set_json_preference(
                    &key,
                    &serde_json::json!({"revision": format!("new-{i}"), "contents": "x"}),
                )
                .unwrap();
            state["mirrorSnapshotRefs"]["history"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"key": key, "revision": format!("new-{i}")}));
        }
        store
            .set_json_preference("playlistSync.v1", &state)
            .unwrap();
        let run = store
            .maintain_playlist_snapshots(3, SnapshotRun::default())
            .unwrap();
        assert_eq!(run.rows_deleted, 2);
        let count = |store: &Store| {
            store
                .get_json_preference("playlistSync.v1")
                .unwrap()
                .unwrap()["mirrorSnapshotRefs"]["history"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(count(&store), 15);
        let mut settings = store.settings().unwrap();
        settings.playlist_snapshot_keep = 3;
        store.save_settings(&settings).unwrap();
        // Dry run with the explicit option reports what would go, and changes nothing.
        let plan = store
            .compact_database(CompactOptions {
                prune_caches: false,
                vacuum: false,
                dry_run: true,
                prune_snapshot_history: true,
            })
            .unwrap();
        assert_eq!(plan.snapshots.unwrap().rows_deleted, 11);
        assert_eq!(count(&store), 15);
        let done = store
            .compact_database(CompactOptions {
                prune_caches: false,
                vacuum: false,
                dry_run: false,
                prune_snapshot_history: true,
            })
            .unwrap();
        assert_eq!(done.snapshots.unwrap().rows_deleted, 11);
        assert_eq!(count(&store), 4);
    }

    #[test]
    fn snapshots_just_under_the_compression_threshold_do_not_loop_forever() {
        let (_dir, store) = store();
        // Contents below the encoder's threshold inside JSON that is longer than the threshold.
        for n in 1..=9 {
            store
                .set_json_preference(
                    &snapshot_key(n),
                    &serde_json::json!({"revision": format!("r{n}"), "capturedAt": "2026-01-01T00:00:00Z",
                        "contents": "x".repeat(COMPRESS_MIN_BYTES - 50), "padding": "y".repeat(200)}),
                )
                .unwrap();
        }
        let mut rounds = 0;
        while store.compress_playlist_snapshots_batch(8).unwrap() > 0 {
            rounds += 1;
            assert!(rounds < 3, "a batch that changes nothing must end the loop");
        }
    }

    #[test]
    fn background_compression_is_lossless_and_batched() {
        let (_dir, store) = store();
        seed(&store, &[("history", 20)]);
        let mut rounds = 0;
        while store.compress_playlist_snapshots_batch(8).unwrap() > 0 {
            rounds += 1;
            assert!(rounds < 10);
        }
        assert_eq!(rounds, 2);
        let state = store.playlist_sync_state().unwrap().unwrap();
        let history = state["mirrorSnapshots"]["history"].as_array().unwrap();
        assert_eq!(history.len(), 20);
        assert!(history[3]["contents"]
            .as_str()
            .unwrap()
            .contains("history 3"));
    }

    #[test]
    fn migration_failure_leaves_everything_in_place() {
        let (_dir, store) = store();
        seed(&store, &[("history", 4)]);
        // A reference with an unknown shape keeps the whole playlist.
        let mut state = store
            .get_json_preference("playlistSync.v1")
            .unwrap()
            .unwrap();
        state["mirrorSnapshotRefs"]["history"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(7));
        store
            .set_json_preference("playlistSync.v1", &state)
            .unwrap();
        let report = store
            .maintain_playlist_snapshots(
                1,
                SnapshotRun {
                    prune_legacy: true,
                    dry_run: false,
                    measure: true,
                },
            )
            .unwrap();
        assert_eq!(report.rows_deleted, 0);
        assert_eq!(report.snapshots_after, 4);
    }

    #[test]
    fn provider_cache_drops_expired_rows_and_evicts_to_the_cap() {
        let (_dir, store) = store();
        store
            .set_provider_cache("ns.a", "old", &serde_json::json!("x".repeat(1000)), 1)
            .unwrap();
        store
            .set_provider_cache("ns.a", "new", &serde_json::json!("y".repeat(1000)), 86_400)
            .unwrap();
        store
            .set_provider_cache(
                "ns.a",
                "later",
                &serde_json::json!("z".repeat(1000)),
                172_800,
            )
            .unwrap();
        store
            .set_provider_cache("library.keep", "k", &serde_json::json!("k".repeat(1000)), 5)
            .unwrap();
        {
            let conn = store.lock_connection().unwrap();
            conn.execute("UPDATE provider_cache SET expires_at='2020-01-01T00:00:00Z' WHERE key IN ('old','k')", []).unwrap();
        }
        let report = store.prune_provider_cache(2500).unwrap();
        assert_eq!(report.expired_deleted, 1);
        assert_eq!(report.evicted, 1);
        assert!(store.get_provider_cache("ns.a", "old").unwrap().is_none());
        assert!(store.get_provider_cache("ns.a", "new").unwrap().is_none());
        assert!(store.get_provider_cache("ns.a", "later").unwrap().is_some());
        let kept: i64 = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM provider_cache WHERE namespace='library.keep'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, 1);
    }

    #[test]
    fn compact_dry_run_changes_nothing_and_vacuum_reports_sizes() {
        let (_dir, store) = store();
        seed(&store, &[("history", 10)]);
        store
            .maintain_playlist_snapshots(
                2,
                SnapshotRun {
                    prune_legacy: true,
                    dry_run: false,
                    measure: true,
                },
            )
            .unwrap();
        let dry = store
            .compact_database(CompactOptions {
                prune_caches: true,
                vacuum: true,
                dry_run: true,
                prune_snapshot_history: false,
            })
            .unwrap();
        assert!(dry.dry_run && !dry.vacuumed);
        let real = store
            .compact_database(CompactOptions {
                prune_caches: true,
                vacuum: true,
                dry_run: false,
                prune_snapshot_history: false,
            })
            .unwrap();
        assert!(real.vacuumed);
        assert!(real.after.file_bytes <= real.before.file_bytes);
        assert_eq!(real.after.free_bytes_in_file, 0);
    }

    /// Manual measurement against a COPY of a real profile database:
    /// `BURRATA_DBCOPY=/path/copy.sqlite cargo test -p burrata-store --lib dbcopy -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dbcopy_measurement() {
        let Ok(path) = std::env::var("BURRATA_DBCOPY") else {
            return;
        };
        let store = Store::open(
            std::path::Path::new(&path),
            std::sync::Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        let t = std::time::Instant::now();
        println!("before: {:?}", store.database_size_report().unwrap());
        let mut batches = 0;
        while store.compress_playlist_snapshots_batch(8).unwrap() > 0 {
            batches += 1;
        }
        println!("compress-only: {batches} batches in {:?}", t.elapsed());
        let keep = store.playlist_snapshot_retention();
        println!(
            "legacy pass: {:?}",
            store
                .maintain_playlist_snapshots(
                    keep,
                    SnapshotRun {
                        prune_legacy: false,
                        dry_run: false,
                        measure: true
                    }
                )
                .unwrap()
        );
        println!(
            "cache: {:?}",
            store
                .prune_provider_cache(DEFAULT_PROVIDER_CACHE_MAX_BYTES)
                .unwrap()
        );
        let opts = CompactOptions {
            prune_caches: false,
            vacuum: true,
            dry_run: false,
            prune_snapshot_history: false,
        };
        let r = store.compact_database(opts).unwrap();
        println!("COMPRESS-ONLY after vacuum: {:?}", r.after);
        let plan = store
            .compact_database(CompactOptions {
                dry_run: true,
                prune_snapshot_history: true,
                vacuum: false,
                prune_caches: false,
            })
            .unwrap();
        println!("prune plan: {:?}", plan.snapshots);
        let r = store
            .compact_database(CompactOptions {
                prune_snapshot_history: true,
                ..opts
            })
            .unwrap();
        println!(
            "COMPRESS+PRUNE after vacuum: {:?} snapshots {:?}",
            r.after, r.snapshots
        );
    }
}
