//! Immutable, lightweight occurrence order for host-created playback contexts.
//! Metadata stays in the catalog and is hydrated only in bounded batches.
use super::*;
use sha2::{Digest, Sha256};

pub const PLAYBACK_VIEW_HYDRATION_LIMIT: usize = 1000;
pub const MAX_VIEW_IDENTITIES: usize = 100_000;
const MAX_RETAINED_MANIFESTS: usize = 64;
const MAX_RETAINED_IDENTITIES: usize = 2_000_000;
const RECENT_GRACE_SECONDS: i64 = 60;

/// A process-local ownership pin. Clone the Arc into active/undo/pending queue owners.
/// Store keeps only Weak references, so abandoned contexts become collectible.
#[derive(Debug)]
pub struct PlaybackViewLease {
    _id: String,
}

fn keep_manifest_references(
    value: &serde_json::Value,
    keep: &mut std::collections::BTreeSet<String>,
) -> Result<()> {
    match value {
        serde_json::Value::Array(values) => {
            for value in values {
                keep_manifest_references(value, keep)?;
            }
        }
        serde_json::Value::Object(values) => {
            for (key, value) in values {
                if key == "queueManifestRefs" {
                    let refs = value.as_object().ok_or(
                        "Cannot verify saved playback references; retaining playback views",
                    )?;
                    for value in refs.values() {
                        let id = value
                            .as_str()
                            .filter(|id| {
                                id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                            })
                            .ok_or(
                                "Cannot verify saved playback references; retaining playback views",
                            )?;
                        keep.insert(id.to_owned());
                    }
                } else if key == "queueManifestId" {
                    let id = value
                        .as_str()
                        .filter(|id| {
                            id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
                        .ok_or(
                            "Cannot verify saved playback references; retaining playback views",
                        )?;
                    keep.insert(id.to_owned());
                } else {
                    keep_manifest_references(value, keep)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn manifest_budget_allows(count: usize, identities: usize, incoming: usize) -> bool {
    count < MAX_RETAINED_MANIFESTS && identities.saturating_add(incoming) <= MAX_RETAINED_IDENTITIES
}

fn collect_in(
    conn: &Connection,
    leases: &mut HashMap<String, std::sync::Weak<PlaybackViewLease>>,
) -> Result<usize> {
    leases.retain(|_, lease| lease.strong_count() > 0);
    let mut keep: std::collections::BTreeSet<String> = leases.keys().cloned().collect();
    // Read/validate persisted references in the same transaction as deletion.
    // Invalid or unfamiliar scalar checkpoints are not evidence of no references.
    let mut query = conn.prepare("SELECT value FROM settings WHERE key IN ('nativePlaybackQueue.v1','nativePlaybackSession.v1','nativePlayback.v1')").map_err(err)?;
    let saved = query
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(err)?;
    drop(query);
    for raw in saved {
        let value: serde_json::Value = serde_json::from_str(&raw).map_err(|_| {
            "Cannot verify saved playback references; retaining playback views".to_owned()
        })?;
        if !value.is_object() && !value.is_array() && !value.is_null() {
            return Err("Cannot verify saved playback references; retaining playback views".into());
        }
        keep_manifest_references(&value, &mut keep)?;
    }
    // A queue kept because it could not be read whole holds on to its views as far as it
    // can be understood; it never stops a collection.
    let mut kept = keep.clone();
    let mut query = conn.prepare("SELECT value FROM settings WHERE key IN ('nativePlaybackQueue.v1.unreadable','nativePlaybackSession.v1.unreadable')").map_err(err)?;
    let unreadable: Vec<String> = query
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(err)?
        .filter_map(std::result::Result::ok)
        .collect();
    drop(query);
    for value in unreadable
        .iter()
        .filter_map(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
    {
        let _ = keep_manifest_references(&value, &mut kept);
    }
    let keep = serde_json::to_string(&keep).map_err(err)?;
    let missing: usize = conn.query_row("SELECT COUNT(*) FROM json_each(?1) j WHERE NOT EXISTS(SELECT 1 FROM playback_view_manifests m WHERE m.id=j.value)", [&keep], |r| r.get(0)).map_err(err)?;
    if missing != 0 {
        return Err(
            "Saved playback references an unavailable view; retaining playback views".into(),
        );
    }
    let keep = serde_json::to_string(&kept).map_err(err)?;
    let cutoff = chrono::Utc::now()
        .timestamp()
        .saturating_sub(RECENT_GRACE_SECONDS);
    conn.execute("DELETE FROM playback_view_manifest_items WHERE manifest_id IN (SELECT id FROM playback_view_manifests WHERE last_used_at < ?1 AND id NOT IN (SELECT value FROM json_each(?2)))", params![cutoff, keep]).map_err(err)?;
    conn.execute("DELETE FROM playback_view_manifests WHERE last_used_at < ?1 AND id NOT IN (SELECT value FROM json_each(?2))", params![cutoff, keep]).map_err(err)
}

fn pin(
    leases: &mut HashMap<String, std::sync::Weak<PlaybackViewLease>>,
    id: &str,
) -> Arc<PlaybackViewLease> {
    if let Some(lease) = leases.get(id).and_then(std::sync::Weak::upgrade) {
        return lease;
    }
    let lease = Arc::new(PlaybackViewLease { _id: id.to_owned() });
    leases.insert(id.to_owned(), Arc::downgrade(&lease));
    lease
}

fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS playback_view_manifests(id TEXT PRIMARY KEY,total INTEGER NOT NULL,last_used_at INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS playback_view_manifest_items(
           manifest_id TEXT NOT NULL,position INTEGER NOT NULL,listing_id TEXT NOT NULL,
           playlist_position INTEGER,PRIMARY KEY(manifest_id,position));
         CREATE INDEX IF NOT EXISTS playback_view_manifest_listing
           ON playback_view_manifest_items(manifest_id,listing_id);",
    ).map_err(err)?;
    let has_timestamp: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('playback_view_manifests') WHERE name='last_used_at')", [], |r| r.get(0)).map_err(err)?;
    if !has_timestamp {
        conn.execute_batch("ALTER TABLE playback_view_manifests ADD COLUMN last_used_at INTEGER NOT NULL DEFAULT 0").map_err(err)?;
    }
    Ok(())
}

fn insert_manifest(
    tx: &Connection,
    id: &str,
    entries: &[TrackPrefixEntry],
    now: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO playback_view_manifests(id,total,last_used_at) VALUES(?1,?2,?3)",
        params![id, entries.len() as i64, now],
    )
    .map_err(err)?;
    {
        let mut insert = tx.prepare("INSERT INTO playback_view_manifest_items(manifest_id,position,listing_id,playlist_position) VALUES(?1,?2,?3,?4)").map_err(err)?;
        for (position, entry) in entries.iter().enumerate() {
            insert
                .execute(params![
                    id,
                    position as i64,
                    entry.listing_id,
                    entry.playlist_position
                ])
                .map_err(err)?;
        }
    }
    Ok(())
}

/// Only for a private staged database during restore. Rebuild local ownership
/// from the mapped identities, never importing a foreign manifest or lease.
/// Missing listings remain unavailable occurrences until the library returns.
pub fn stage_playback_view(
    tx: &rusqlite::Transaction<'_>,
    entries: &[TrackPrefixEntry],
) -> Result<String> {
    if entries.is_empty() || entries.len() > MAX_VIEW_IDENTITIES {
        return Err("Invalid staged playback context size".into());
    }
    initialize(tx)?;
    let id = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(entries).map_err(err)?)
    );
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM playback_view_manifests WHERE id=?1)",
            [&id],
            |r| r.get(0),
        )
        .map_err(err)?;
    if !exists {
        insert_manifest(tx, &id, entries, chrono::Utc::now().timestamp())?;
    }
    Ok(id)
}

impl Store {
    /// Library tracks need not belong to any playlist, so the playlist-only
    /// change journal can miss their edits. These two constant-time counters
    /// cover both local writes and commits through another SQLite connection.
    pub fn playback_view_revision(&self) -> Result<(i64, i64)> {
        let conn = self.lock_connection()?;
        let local = conn
            .query_row("SELECT total_changes()", [], |r| r.get(0))
            .map_err(err)?;
        let external = conn
            .query_row("PRAGMA main.data_version", [], |r| r.get(0))
            .map_err(err)?;
        Ok((local, external))
    }

    /// Convenience for callers which do not own an in-flight playback operation.
    pub fn create_playback_view_manifest(&self, entries: &[TrackPrefixEntry]) -> Result<String> {
        self.create_playback_view_manifest_leased(entries)
            .map(|(id, _lease)| id)
    }

    /// Creation and pinning are atomic with collection. The service holds the
    /// returned lease until native playback accepts or rejects the request.
    pub fn create_playback_view_manifest_leased(
        &self,
        entries: &[TrackPrefixEntry],
    ) -> Result<(String, Arc<PlaybackViewLease>)> {
        if entries.is_empty() || entries.len() > MAX_VIEW_IDENTITIES {
            return Err("Playback view has an unsupported number of identities".into());
        }
        let bytes = serde_json::to_vec(entries).map_err(err)?;
        let id = format!("{:x}", Sha256::digest(&bytes));
        // Every pin/collection path uses this lock order. No engine state lock
        // is called from here, avoiding store -> engine lock inversions.
        let mut leases = self.playback_view_leases.lock().map_err(err)?;
        let mut conn = self.lock_connection()?;
        initialize(&conn)?;
        let tx = conn.transaction().map_err(err)?;
        let existing: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM playback_view_manifests WHERE id=?1)",
                [&id],
                |r| r.get(0),
            )
            .map_err(err)?;
        let now = chrono::Utc::now().timestamp();
        if existing {
            tx.execute(
                "UPDATE playback_view_manifests SET last_used_at=?2 WHERE id=?1",
                params![id, now],
            )
            .map_err(err)?;
            tx.commit().map_err(err)?;
            let lease = pin(&mut leases, &id);
            return Ok((id, lease));
        }
        collect_in(&tx, &mut leases)?;
        let (count, identities): (usize, usize) = tx
            .query_row(
                "SELECT COUNT(*),COALESCE(SUM(total),0) FROM playback_view_manifests",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(err)?;
        if !manifest_budget_allows(count, identities, entries.len()) {
            return Err(
                "Playback context storage is busy; finish or clear older queues and try again"
                    .into(),
            );
        }
        let ids: Vec<_> = entries.iter().map(|entry| &entry.listing_id).collect();
        let present: usize = tx
            .query_row(
                "SELECT COUNT(*) FROM json_each(?1) j JOIN catalog_listings l ON l.id=j.value",
                [serde_json::to_string(&ids).map_err(err)?],
                |r| r.get(0),
            )
            .map_err(err)?;
        if present != entries.len() {
            return Err(
                "Playback view changed while its order was being captured; try again".into(),
            );
        }
        insert_manifest(&tx, &id, entries, now)?;
        tx.commit().map_err(err)?;
        let lease = pin(&mut leases, &id);
        Ok((id, lease))
    }

    pub fn lease_playback_view_manifest(&self, id: &str) -> Result<Arc<PlaybackViewLease>> {
        let mut leases = self.playback_view_leases.lock().map_err(err)?;
        let conn = self.lock_connection()?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM playback_view_manifests WHERE id=?1)",
                [id],
                |r| r.get(0),
            )
            .map_err(err)?;
        if !exists {
            return Err("Playback view is unavailable; open the list again".into());
        }
        Ok(pin(&mut leases, id))
    }

    /// No joins against current membership: later library edits must not reorder a running queue.
    /// Whether the view is still there. An error means it could not be asked.
    pub fn has_playback_view_manifest(&self, id: &str) -> Result<bool> {
        self.lock_connection()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM playback_view_manifests WHERE id=?1)",
                [id],
                |row| row.get(0),
            )
            .map_err(err)
    }

    pub fn playback_view_manifest(&self, id: &str) -> Result<Vec<TrackPrefixEntry>> {
        let conn = self.lock_connection()?;
        let total: usize = conn
            .query_row(
                "SELECT total FROM playback_view_manifests WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(|_| "Playback view is unavailable; open the list again".to_owned())?;
        if total == 0 || total > MAX_VIEW_IDENTITIES {
            return Err("Invalid playback view size".into());
        }
        let mut query = conn.prepare("SELECT listing_id,playlist_position FROM playback_view_manifest_items WHERE manifest_id=?1 ORDER BY position").map_err(err)?;
        let rows = query
            .query_map([id], |r| {
                Ok(TrackPrefixEntry {
                    listing_id: r.get(0)?,
                    playlist_position: r.get(1)?,
                })
            })
            .map_err(err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?;
        if rows.len() != total {
            return Err("Playback view is incomplete; open the list again".into());
        }
        Ok(rows)
    }

    /// Lightweight source-specific projection for host preparation (for example,
    /// radio-song catalog resolution); never hydrate unrelated library rows.
    pub fn playback_view_ids_for_provider(&self, id: &str, provider: &str) -> Result<Vec<String>> {
        let conn = self.lock_connection()?;
        let mut query = conn.prepare("SELECT DISTINCT m.listing_id FROM playback_view_manifest_items m JOIN catalog_listings l ON l.id=m.listing_id WHERE m.manifest_id=?1 AND l.provider=?2").map_err(err)?;
        let rows = query
            .query_map(params![id, provider], |r| r.get(0))
            .map_err(err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows)
    }

    /// Safe collection is automatic on admission. This explicit hook is useful
    /// after restore/queue cleanup; active, pending and persisted contexts survive.
    pub fn collect_playback_view_manifests(&self) -> Result<usize> {
        let mut leases = self.playback_view_leases.lock().map_err(err)?;
        let mut conn = self.lock_connection()?;
        let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='playback_view_manifests')", [], |r| r.get(0)).map_err(err)?;
        if !exists {
            return Ok(0);
        }
        initialize(&conn)?;
        let tx = conn.transaction().map_err(err)?;
        let removed = collect_in(&tx, &mut leases)?;
        tx.commit().map_err(err)?;
        Ok(removed)
    }

    /// Hydrate a bounded set in request order, preserving repeated and missing occurrences.
    /// One batch hydration replaces per-track asset/recording lookups.
    pub fn playback_view_tracks(&self, id: &str, ids: &[String]) -> Result<Vec<Track>> {
        if ids.len() > PLAYBACK_VIEW_HYDRATION_LIMIT {
            return Err("Playback view hydration batch is too large".into());
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock_connection()?;
        let requested = serde_json::to_string(ids).map_err(err)?;
        let members: usize = conn.query_row(
            "SELECT COUNT(*) FROM json_each(?2) j WHERE EXISTS(SELECT 1 FROM playback_view_manifest_items m WHERE m.manifest_id=?1 AND m.listing_id=j.value)",
            params![id, requested], |r| r.get(0),
        ).map_err(err)?;
        if members != ids.len() {
            return Err("Track does not belong to this playback view".into());
        }
        let mut query = conn.prepare("SELECT l.metadata FROM catalog_listings l WHERE l.id IN (SELECT value FROM json_each(?1))").map_err(err)?;
        let raw = query
            .query_map([&requested], |r| r.get::<_, String>(0))
            .map_err(err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?;
        drop(query);
        let tracks = raw
            .into_iter()
            .map(decode::<Track>)
            .collect::<Result<Vec<_>>>()?;
        let hydrated = hydrate_track_batches(self.hooks.as_ref(), &conn, tracks, true)?;
        let by_id: HashMap<_, _> = hydrated
            .into_iter()
            .map(|track| (track.id.clone(), track))
            .collect();
        Ok(ids
            .iter()
            .map(|id| {
                by_id.get(id).cloned().unwrap_or_else(|| Track {
                    id: id.clone(),
                    provider: "unavailable".into(),
                    title: "Unavailable track".into(),
                    ..Track::default()
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn open(path: &Path) -> Store {
        Store::open(path, Arc::new(crate::hooks::NoopStoreHooks)).unwrap()
    }
    fn entry(id: &str, position: i64) -> TrackPrefixEntry {
        TrackPrefixEntry {
            listing_id: id.into(),
            playlist_position: Some(position),
        }
    }
    #[test]
    fn playback_view_preserves_duplicates_order_and_reopens_without_metadata_copies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let store = open(&path);
        for id in ["view:a", "view:b"] {
            store
                .save_track(&Track {
                    id: id.into(),
                    title: id.into(),
                    provider: "view".into(),
                    provider_id: id.strip_prefix("view:").unwrap().into(),
                    ..Track::default()
                })
                .unwrap();
        }
        let entries = vec![entry("view:b", 1), entry("view:a", 2), entry("view:b", 3)];
        let manifest = store.create_playback_view_manifest(&entries).unwrap();
        assert_eq!(
            manifest,
            store.create_playback_view_manifest(&entries).unwrap()
        );
        drop(store);
        let store = open(&path);
        let restored = store.playback_view_manifest(&manifest).unwrap();
        assert_eq!(
            restored
                .iter()
                .map(|e| e.listing_id.as_str())
                .collect::<Vec<_>>(),
            ["view:b", "view:a", "view:b"]
        );
        assert_eq!(
            restored
                .iter()
                .map(|e| e.playlist_position)
                .collect::<Vec<_>>(),
            [Some(1), Some(2), Some(3)]
        );
        let ids = restored
            .into_iter()
            .map(|e| e.listing_id)
            .collect::<Vec<_>>();
        let tracks = store.playback_view_tracks(&manifest, &ids).unwrap();
        assert_eq!(
            tracks.iter().map(|t| &t.id).collect::<Vec<_>>(),
            ids.iter().collect::<Vec<_>>()
        );
        assert!(store
            .playback_view_tracks(&manifest, &["not-a-member".into()])
            .is_err());
        assert!(store
            .playback_view_tracks(&manifest, &vec!["view:a".into(); 1001])
            .is_err());
    }
    #[test]
    fn playback_view_retains_missing_occurrences_and_rejects_nonstore_sources() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir.path().join("library.sqlite"));
        assert!(store
            .create_playback_view_manifest(&[entry("missing", 1)])
            .is_err());
        store
            .save_track(&Track {
                id: "view:removed".into(),
                provider: "view".into(),
                provider_id: "removed".into(),
                ..Track::default()
            })
            .unwrap();
        let manifest = store
            .create_playback_view_manifest(&[entry("view:removed", 1)])
            .unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute("DELETE FROM catalog_listings WHERE id='view:removed'", [])
            .unwrap();
        let tracks = store
            .playback_view_tracks(&manifest, &["view:removed".into(), "view:removed".into()])
            .unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(tracks
            .iter()
            .all(|t| t.id == "view:removed" && t.provider == "unavailable"));
        assert_eq!(store.playback_view_manifest(&manifest).unwrap().len(), 1);
    }
    fn gc_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir.path().join("library.sqlite"));
        store
            .save_track(&Track {
                id: "view:gc".into(),
                provider: "view".into(),
                provider_id: "gc".into(),
                ..Track::default()
            })
            .unwrap();
        (dir, store)
    }
    fn age(store: &Store, id: &str) {
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE playback_view_manifests SET last_used_at=0 WHERE id=?1",
                [id],
            )
            .unwrap();
    }
    #[test]
    fn playback_view_gc_retains_active_undo_inflight_persisted_and_recent_references() {
        let (_dir, store) = gc_store();
        let (active, lease) = store
            .create_playback_view_manifest_leased(&[entry("view:gc", 1)])
            .unwrap();
        let undo = lease.clone();
        drop(lease);
        let persisted = store
            .create_playback_view_manifest(&[entry("view:gc", 2)])
            .unwrap();
        let unused = store
            .create_playback_view_manifest(&[entry("view:gc", 3)])
            .unwrap();
        let recent = store
            .create_playback_view_manifest(&[entry("view:gc", 4)])
            .unwrap();
        for id in [&active, &persisted, &unused] {
            age(&store, id);
        }
        store
            .save_playback_checkpoint(
                Some(&serde_json::json!({"queueManifestRefs":{"saved-occurrence":persisted}})),
                None,
            )
            .unwrap();
        assert_eq!(store.collect_playback_view_manifests().unwrap(), 1);
        assert!(store.playback_view_manifest(&unused).is_err());
        for id in [&active, &persisted, &recent] {
            assert!(store.playback_view_manifest(id).is_ok());
        }
        drop(undo);
        assert_eq!(store.collect_playback_view_manifests().unwrap(), 1);
        assert!(store.lease_playback_view_manifest(&active).is_err());
        store
            .save_playback_checkpoint(Some(&serde_json::json!({"queueManifestRefs":{}})), None)
            .unwrap();
        assert_eq!(store.collect_playback_view_manifests().unwrap(), 1);
    }
    #[test]
    fn playback_view_gc_refuses_unverifiable_saved_references() {
        let (_dir, store) = gc_store();
        let id = store
            .create_playback_view_manifest(&[entry("view:gc", 1)])
            .unwrap();
        age(&store, &id);
        for invalid in [
            "broken-json".to_owned(),
            serde_json::json!({"queueManifestRefs":{"bad":42}}).to_string(),
            serde_json::json!({"queueManifestRefs":{"missing":"a".repeat(64)}}).to_string(),
        ] {
            store.lock_connection().unwrap().execute("INSERT INTO settings(key,value) VALUES('nativePlaybackQueue.v1',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [&invalid]).unwrap();
            assert!(store.collect_playback_view_manifests().is_err());
            assert!(store.playback_view_manifest(&id).is_ok());
        }
    }
    #[test]
    fn playback_view_gc_bounds_admission_without_evicting_owned_contexts() {
        let (_dir, store) = gc_store();
        let mut owned = Vec::new();
        for position in 0..MAX_RETAINED_MANIFESTS {
            owned.push(
                store
                    .create_playback_view_manifest_leased(&[entry("view:gc", position as i64)])
                    .unwrap(),
            );
        }
        assert!(store
            .create_playback_view_manifest(&[entry("view:gc", 999)])
            .is_err());
        assert!(
            store
                .create_playback_view_manifest(&[entry("view:gc", 0)])
                .is_ok(),
            "reuse needs no new storage"
        );
        for (id, _) in &owned {
            age(&store, id);
        }
        assert_eq!(store.collect_playback_view_manifests().unwrap(), 0);
        drop(owned);
        assert_eq!(
            store.collect_playback_view_manifests().unwrap(),
            MAX_RETAINED_MANIFESTS
        );
        assert!(store
            .create_playback_view_manifest(&[entry("view:gc", 999)])
            .is_ok());
        assert!(manifest_budget_allows(0, MAX_RETAINED_IDENTITIES - 1, 1));
        assert!(!manifest_budget_allows(0, MAX_RETAINED_IDENTITIES, 1));
        assert!(!manifest_budget_allows(0, usize::MAX, 1));
    }
}
