//! Catalog enrichment records for YouTube rows and local retags: one row per track
//! with its state (suggested, applied, dismissed, undone, nomatch), the
//! scored match and, for applied enrichment, the per-field undo record.
//! Additive schema created on open; it does not change `user_version`.
//! The table is derived state and is not part of backups.
use super::*;

pub const MAX_ENRICHMENT_PAYLOAD_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EnrichmentRecord {
    pub track_id: String,
    /// `suggested`, `applied`, `dismissed`, `undone`, `nomatch`.
    pub state: String,
    /// The scored catalog match (opaque JSON to the store).
    #[serde(default)]
    pub matched: serde_json::Value,
    /// For `applied`: the fields written, each with its previous value.
    #[serde(default)]
    pub changes: serde_json::Value,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub updated_at: String,
}

pub const STATES: [&str; 5] = ["suggested", "applied", "dismissed", "undone", "nomatch"];

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalog_enrichment(
            track_id TEXT PRIMARY KEY,
            state TEXT NOT NULL CHECK(state IN ('suggested','applied','dismissed','undone','nomatch')),
            matched TEXT NOT NULL DEFAULT 'null',
            changes TEXT NOT NULL DEFAULT 'null',
            attempts INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS catalog_enrichment_state ON catalog_enrichment(state,updated_at);
         CREATE TABLE IF NOT EXISTS retag_memberships(
             collection_id TEXT NOT NULL, recording_id TEXT NOT NULL, track_id TEXT NOT NULL,
             position INTEGER NOT NULL, PRIMARY KEY(collection_id,recording_id,track_id));
         CREATE TRIGGER IF NOT EXISTS retag_member_deleted AFTER DELETE ON collection_members BEGIN
             DELETE FROM retag_memberships WHERE collection_id=OLD.collection_id AND recording_id=OLD.recording_id;
         END;
         CREATE TRIGGER IF NOT EXISTS retag_member_updated AFTER UPDATE ON collection_members
         WHEN OLD.position<>NEW.position OR OLD.collection_id<>NEW.collection_id OR OLD.recording_id<>NEW.recording_id BEGIN
             DELETE FROM retag_memberships WHERE collection_id=OLD.collection_id AND recording_id=OLD.recording_id;
         END;
         CREATE TRIGGER IF NOT EXISTS retag_member_replaced AFTER INSERT ON collection_members BEGIN
             DELETE FROM retag_memberships WHERE collection_id=NEW.collection_id AND recording_id=NEW.recording_id;
         END;",
    )
    .map_err(err)
}

fn record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EnrichmentRecord> {
    let parse = |raw: String| serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
    Ok(EnrichmentRecord {
        track_id: row.get(0)?,
        state: row.get(1)?,
        matched: parse(row.get(2)?),
        changes: parse(row.get(3)?),
        attempts: row.get::<_, i64>(4)?.max(0) as u32,
        updated_at: row.get(5)?,
    })
}

const COLUMNS: &str = "track_id,state,matched,changes,attempts,updated_at";

// A delete followed by a re-add can reproduce even the same position.
// Keep a witness only for memberships involved in an outstanding merge.
fn capture_memberships(tx: &Connection, listing: &str, primary: &str) -> Result<serde_json::Value> {
    // If both sides were present, INSERT OR IGNORE may have kept the later
    // position. Align membership with the first surviving occurrence.
    tx.execute(
        "WITH first_entry AS (
        SELECT e.collection_id,MIN(e.position) AS position
        FROM catalog_listings l JOIN playlist_ordered_entries e ON e.listing_id=l.id
        WHERE l.recording_id=?1 GROUP BY e.collection_id)
        UPDATE collection_members AS m SET position=f.position FROM first_entry f
        WHERE m.collection_id=f.collection_id AND m.recording_id=?1 AND m.position<>f.position",
        [primary],
    )
    .map_err(err)?;
    tx.execute("INSERT INTO retag_memberships(collection_id,recording_id,track_id,position)
        SELECT collection_id,recording_id,?1,position FROM collection_members WHERE recording_id=?2",
        params![listing,primary]).map_err(err)?;
    Ok(serde_json::json!({"favorites":favorites_id(tx)?, "ordered":ordered_entries(tx,primary)?}))
}

fn favorites_id(tx: &Connection) -> Result<Option<String>> {
    tx.query_row("SELECT (SELECT NULLIF(json_extract(value,'$.favoritesPlaylistId'),'') FROM settings WHERE key='playlistPreferences.v1')",[],|r|r.get(0)).map_err(err)
}

fn ordered_entries(tx: &Connection, primary: &str) -> Result<serde_json::Value> {
    let mut stmt = tx
        .prepare(
            "SELECT e.collection_id,e.position,e.listing_id,e.occurrence_id
        FROM catalog_listings l JOIN playlist_ordered_entries e ON e.listing_id=l.id
        WHERE l.recording_id=?1 ORDER BY e.collection_id,e.position",
        )
        .map_err(err)?;
    let rows = stmt
        .query_map([primary], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(err)?;
    Ok(serde_json::json!(rows))
}

fn undo_retag(
    tx: &Connection,
    snapshot: &serde_json::Value,
    listing: &str,
    primary: &str,
    other: &str,
) -> Result<()> {
    let post = &snapshot["postMerge"];
    if !post["ordered"].is_array() {
        return Err(
            "Cannot safely undo this older merge because its playlist history is missing".into(),
        );
    }
    let favorites = favorites_id(tx)?;
    if favorites.as_deref() != post["favorites"].as_str() {
        return Err("Cannot safely undo because the selected favorites playlist changed".into());
    }
    let entries = ordered_entries(tx, primary)?;
    let mut safe = snapshot.clone();
    let members = safe["other"]["members"]
        .as_array_mut()
        .ok_or("Missing retag memberships")?;
    let mut restore = Vec::new();
    for member in members.drain(..) {
        let id = member[0].as_str().ok_or("Invalid retag membership")?;
        let unchanged:bool=tx.query_row("SELECT EXISTS(
            SELECT 1 FROM retag_memberships w JOIN collection_members m USING(collection_id,recording_id,position)
            WHERE w.track_id=?1 AND w.collection_id=?2 AND w.recording_id=?3)
            AND NOT EXISTS(SELECT 1 FROM collection_members WHERE collection_id=?2 AND recording_id=?4)
            AND NOT EXISTS(SELECT 1 FROM playlist_ordered_collections WHERE collection_id=?2)",
            params![listing,id,primary,other],|r|r.get(0)).map_err(err)?;
        if unchanged {
            restore.push(member);
        }
    }
    *members = restore;
    Store::undo_merge_in(tx, &safe)?;
    tx.execute("DELETE FROM retag_memberships WHERE track_id=?1", [listing])
        .map_err(err)?;

    // Listing IDs remain authoritative across a split. Preserve every live
    // occurrence (including repeats and moves), projecting its first position.
    let changed = entries != post["ordered"];
    let mut ordered = std::collections::BTreeSet::new();
    for row in entries.as_array().into_iter().flatten() {
        if !changed && row[2] != listing {
            continue;
        }
        ordered.insert(row[0].as_str().ok_or("Invalid ordered retag membership")?);
    }
    for id in ordered {
        tx.execute(
            "DELETE FROM collection_members WHERE collection_id=?1 AND recording_id IN (?2,?3)",
            params![id, primary, other],
        )
        .map_err(err)?;
        tx.execute("INSERT INTO collection_members(collection_id,recording_id,position)
            SELECT e.collection_id,l.recording_id,MIN(e.position) FROM playlist_ordered_entries e
            JOIN catalog_listings l ON l.id=e.listing_id WHERE e.collection_id=?1 AND l.recording_id IN (?2,?3)
            GROUP BY l.recording_id",params![id,primary,other]).map_err(err)?;
    }
    if let Some(id) = favorites {
        tx.execute(
            "UPDATE recordings SET favorite=EXISTS(SELECT 1 FROM collection_members
            WHERE collection_id=?1 AND recording_id=recordings.id) WHERE id IN (?2,?3)",
            params![id, primary, other],
        )
        .map_err(err)?;
    }
    Ok(())
}

// Include every listing (aliases included) and asset on both sides. Keep the
// digest private and omit mutable playback, favorite and disposition fields.
fn retag_identity(conn: &Connection, matched: &serde_json::Value) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    let mut stmt=conn.prepare_cached(
        "SELECT json_array(r.id,r.version,r.manual_metadata,
            (SELECT json_group_array(json_array(id,in_library,
                json_extract(metadata,'$.artist','$.title','$.durationSeconds','$.version',
                    '$.assetId','$.codec','$.localPath')) ORDER BY id)
                FROM catalog_listings WHERE recording_id=r.id),
            (SELECT json_group_array(json_array(id,path,hash,
                json_extract(payload,'$.sourceCodec','$.finalCodec','$.durationSeconds',
                    '$.track.id','$.track.artist','$.track.title','$.track.durationSeconds')) ORDER BY id)
                FROM local_assets WHERE recording_id=r.id))
         FROM recordings r WHERE r.id=?1"
    ).map_err(err)?;
    for key in ["originalRecording", "newRecording"] {
        let row = stmt
            .query_row([matched[key].as_str()], |r| r.get::<_, String>(0))
            .optional()
            .map_err(err)?;
        digest.update(row.unwrap_or_default().as_bytes());
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn stale_retag(conn: &Connection, record: &EnrichmentRecord) -> Result<bool> {
    Ok(record.state == "suggested"
        && record.matched["source"] == "local-retag"
        && record.matched["identity"] != retag_identity(conn, &record.matched)?)
}

// Filter before LIMIT/OFFSET so a stale suggestion never consumes a page slot.
fn stale_suggestions(conn: &Connection, state: &str) -> Result<String> {
    let mut ids = Vec::new();
    if state == "suggested" {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM catalog_enrichment
            WHERE state='suggested' AND json_extract(matched,'$.source')='local-retag'"
            ))
            .map_err(err)?;
        for row in stmt.query_map([], record_from_row).map_err(err)? {
            let record = row.map_err(err)?;
            if stale_retag(conn, &record)? {
                ids.push(record.track_id);
            }
        }
    }
    encode(&ids)
}

impl Store {
    pub(super) fn suggest_retag(
        conn: &Connection,
        old: &LocalAsset,
        new: &LocalAsset,
    ) -> Result<()> {
        let recording = |id: &str| {
            conn.query_row(
                "SELECT recording_id FROM local_assets WHERE id=?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .map_err(err)
        };
        let mut matched = serde_json::json!({
            "originalRecording":recording(&old.id)?, "newRecording":recording(&new.id)?,
            "source":"local-retag", "targetId":old.track.id, "artist":old.track.artist,
            "title":old.track.title, "assetId":new.id, "oldAssetId":old.id,
            "oldHash":old.hash, "newHash":new.hash,
        });
        matched["identity"] = retag_identity(conn, &matched)?.into();
        // Never replace a previous decision or an applied merge's undo record.
        conn.execute(
            "INSERT OR IGNORE INTO catalog_enrichment(track_id,state,matched,updated_at)
            SELECT ?1,'suggested',?2,?3 WHERE NOT EXISTS
            (SELECT 1 FROM local_audio_hashes WHERE file_hash=?4)",
            params![
                new.track.id,
                encode(&matched)?,
                chrono::Utc::now().to_rfc3339(),
                old.hash
            ],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Keep the decision, recording links, file ownership and undo data atomic.
    pub fn review_retag(&self, record: &EnrichmentRecord) -> Result<EnrichmentRecord> {
        let _permit = self.try_library_write()?;
        let mut conn = self.lock_connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let mut current = tx
            .query_row(
                &format!("SELECT {COLUMNS} FROM catalog_enrichment WHERE track_id=?1"),
                [&record.track_id],
                record_from_row,
            )
            .map_err(err)?;
        let stale = "This retag suggestion no longer matches the Library";
        if &current != record
            || record.matched["source"] != "local-retag"
            || stale_retag(&tx, record)?
        {
            return Err(stale.into());
        }
        let field = |key: &str| record.matched[key].as_str().ok_or(stale);
        let target = field("targetId")?;
        let asset = field("assetId")?;
        let listing = &record.track_id;
        let key = format!("replaced|{listing}");
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_assets a JOIN catalog_listings l ON l.recording_id=a.recording_id
                WHERE a.id=?1 AND (?2 IS NULL OR a.hash=?2) AND l.id=?3 AND l.in_library=1
                AND json_extract(a.payload,'$.track.id')=l.id)",
            params![asset,(record.state=="suggested").then_some(field("newHash")?),listing], |r|r.get(0)).map_err(err)?;
        if !valid {
            return Err(stale.into());
        }
        match record.state.as_str() {
            "suggested" => {
                let snapshot = Self::merge_snapshot_in(&tx, target, listing, Some(asset))?;
                let primary = snapshot["primary"]["recording"].as_str().ok_or(stale)?;
                let other = snapshot["other"]["recording"].as_str().ok_or(stale)?;
                // A later relink, another merge or a second alias invalidates
                // the original pair. Undo only knows about one new listing.
                let valid: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM local_assets WHERE id=?1 AND hash=?2 AND recording_id=?3
                      AND path=(SELECT path FROM local_assets WHERE id=?6) || '.replaced-' || substr(hash,1,12))
                     AND (SELECT COUNT(*) FROM catalog_listings WHERE recording_id=?4)=1
                     AND NOT EXISTS(SELECT 1 FROM sync_meta WHERE key=?5)",
                    params![field("oldAssetId")?,field("oldHash")?,primary,other,key,asset], |r|r.get(0)).map_err(err)?;
                if !valid
                    || primary == other
                    || primary != field("originalRecording")?
                    || other != field("newRecording")?
                {
                    return Err(stale.into());
                }
                Self::merge_recordings_in(&tx, target, std::slice::from_ref(listing))?;
                let post = capture_memberships(&tx, listing, primary)?;
                current.changes = snapshot;
                current.changes["postMerge"] = post;
                current.state = "applied".into();
            }
            "applied" => {
                let snapshot = &current.changes;
                let primary = snapshot["primary"]["recording"].as_str().ok_or(stale)?;
                let other = snapshot["other"]["recording"].as_str().ok_or(stale)?;
                let valid: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM catalog_listings WHERE id=?1 AND recording_id=?2)
                     AND NOT EXISTS(SELECT 1 FROM catalog_listings WHERE recording_id=?3)
                     AND EXISTS(SELECT 1 FROM sync_meta WHERE key=?4 AND value IN (?1,?2))",
                    params![target,primary,other,key],|r|r.get(0)).map_err(err)?;
                if !valid
                    || snapshot["other"]["listing"] != *listing
                    || snapshot["primary"]["listing"] != target
                {
                    return Err(stale.into());
                }
                if tx
                    .execute(
                        "UPDATE local_assets SET recording_id=?1 WHERE id=?2 AND recording_id=?3",
                        params![other, asset, primary],
                    )
                    .map_err(err)?
                    != 1
                {
                    return Err(stale.into());
                }
                undo_retag(&tx, snapshot, listing, primary, other)?;
                tx.execute("DELETE FROM sync_meta WHERE key=?1", [key])
                    .map_err(err)?;
                current.state = "undone".into();
                current.changes = serde_json::Value::Null;
            }
            _ => return Err(stale.into()),
        }
        current.updated_at = chrono::Utc::now().to_rfc3339();
        let changes = encode(&current.changes)?;
        if changes.len() > MAX_ENRICHMENT_PAYLOAD_BYTES {
            return Err("Retag undo record is too large".into());
        }
        tx.execute(
            "UPDATE catalog_enrichment SET state=?2,changes=?3,updated_at=?4 WHERE track_id=?1",
            params![listing, current.state, changes, current.updated_at],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(current)
    }

    pub fn get_enrichment(&self, track_id: &str) -> Result<Option<EnrichmentRecord>> {
        let conn = self.lock_connection()?;
        let record = conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM catalog_enrichment WHERE track_id=?1"),
                [track_id],
                record_from_row,
            )
            .optional()
            .map_err(err)?;
        if let Some(r) = &record {
            if stale_retag(&conn, r)? {
                return Ok(None);
            }
        }
        Ok(record)
    }

    /// Insert or replace the record; `updated_at` is set here.
    pub fn put_enrichment(&self, record: &EnrichmentRecord) -> Result<EnrichmentRecord> {
        if !STATES.contains(&record.state.as_str()) {
            return Err("Unknown enrichment state".into());
        }
        let matched = encode(&record.matched)?;
        let changes = encode(&record.changes)?;
        if matched.len() > MAX_ENRICHMENT_PAYLOAD_BYTES
            || changes.len() > MAX_ENRICHMENT_PAYLOAD_BYTES
        {
            return Err("Enrichment record is too large".into());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let conn = self.lock_connection()?;
        conn.execute(
            "INSERT INTO catalog_enrichment(track_id,state,matched,changes,attempts,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(track_id) DO UPDATE SET state=excluded.state,matched=excluded.matched,
               changes=excluded.changes,attempts=excluded.attempts,updated_at=excluded.updated_at",
            params![
                record.track_id,
                record.state,
                matched,
                changes,
                record.attempts,
                now
            ],
        )
        .map_err(err)?;
        Ok(EnrichmentRecord {
            updated_at: now,
            ..record.clone()
        })
    }

    pub fn list_enrichments(
        &self,
        state: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<EnrichmentRecord>> {
        let conn = self.lock_read_connection()?;
        let mut statement = conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM catalog_enrichment WHERE state=?1
                 AND track_id NOT IN (SELECT value FROM json_each(?4))
                 ORDER BY updated_at DESC,track_id LIMIT ?2 OFFSET ?3"
            ))
            .map_err(err)?;
        let rows = statement
            .query_map(
                params![
                    state,
                    limit.min(500) as i64,
                    offset as i64,
                    stale_suggestions(&conn, state)?
                ],
                record_from_row,
            )
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok(rows)
    }

    pub fn count_enrichments(&self, state: &str) -> Result<u64> {
        let conn = self.lock_read_connection()?;
        conn.query_row(
            "SELECT COUNT(*) FROM catalog_enrichment WHERE state=?1 AND track_id NOT IN (SELECT value FROM json_each(?2))",
            params![state,stale_suggestions(&conn,state)?],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count.max(0) as u64)
        .map_err(err)
    }

    /// Library YouTube rows after `after_id` that lack an artist or album and
    /// are new or due for another attempt, in id order (a resumable cursor).
    pub fn youtube_enrichment_backlog(&self, after_id: &str, limit: usize) -> Result<Vec<Track>> {
        let conn = self.lock_read_connection()?;
        let mut statement = conn
            .prepare(
                "SELECT l.id FROM catalog_listings l
                 WHERE l.provider='youtube' AND l.in_library=1 AND l.id>?1
                   AND (COALESCE(json_extract(l.metadata,'$.artist'),'')=''
                        OR COALESCE(json_extract(l.metadata,'$.album'),'')='')
                   AND NOT EXISTS(SELECT 1 FROM catalog_enrichment e WHERE e.track_id=l.id
                       AND NOT (e.state='nomatch' AND e.attempts<3
                           AND julianday(e.updated_at)<julianday('now','-7 days')))
                 ORDER BY l.id LIMIT ?2",
            )
            .map_err(err)?;
        let ids = statement
            .query_map(params![after_id, limit.min(200) as i64], |row| {
                row.get::<_, String>(0)
            })
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        drop(statement);
        drop(conn);
        let mut tracks = Vec::new();
        for id in ids {
            if let Some(track) = self.get_track(&id)? {
                tracks.push(track);
            }
        }
        Ok(tracks)
    }

    /// Rewrite the raw listing metadata of `track_id` in place. Unlike
    /// `cache_track`, a field set back to null stays null. `edit` returns
    /// whether it changed anything. Manual edits live in
    /// `recordings.manual_metadata` and still overlay the result.
    pub fn edit_listing_metadata<F>(&self, track_id: &str, edit: F) -> Result<bool>
    where
        F: FnOnce(&mut serde_json::Value) -> bool,
    {
        self.edit_listing_metadata_checked(track_id, None, edit)
    }

    /// Rehydrate under the writer lock so manual edits cannot race an automatic fill.
    pub fn edit_listing_metadata_checked<F>(
        &self,
        track_id: &str,
        expected: Option<&Track>,
        edit: F,
    ) -> Result<bool>
    where
        F: FnOnce(&mut serde_json::Value) -> bool,
    {
        let conn = self.lock_connection()?;
        let raw: String = conn
            .query_row(
                "SELECT metadata FROM catalog_listings WHERE id=?1",
                [track_id],
                |row| row.get(0),
            )
            .map_err(err)?;
        if let Some(expected) = expected {
            let current = hydrate(self.hooks.as_ref(), &conn, decode(raw.clone())?)?;
            if &current != expected {
                return Err("Track metadata changed during catalog search".into());
            }
        }
        let mut metadata: serde_json::Value = decode(raw)?;
        if !edit(&mut metadata) {
            return Ok(false);
        }
        conn.execute(
            "UPDATE catalog_listings SET metadata=?1,updated_at=?2 WHERE id=?3",
            params![
                encode(&metadata)?,
                chrono::Utc::now().to_rfc3339(),
                track_id
            ],
        )
        .map_err(err)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("burrata.sqlite")).unwrap();
        (dir, store)
    }

    fn yt(id: &str, artist: &str, album: Option<&str>) -> Track {
        Track {
            id: format!("youtube:{id}"),
            provider: "youtube".into(),
            provider_id: id.into(),
            source_url: format!("https://www.youtube.com/watch?v={id}"),
            title: "T".into(),
            artist: artist.into(),
            album: album.map(str::to_owned),
            ..Track::default()
        }
    }

    #[test]
    fn records_round_trip_and_list_by_state() {
        let (_dir, store) = store();
        let record = EnrichmentRecord {
            track_id: "youtube:a".into(),
            state: "suggested".into(),
            matched: serde_json::json!({"artist": "X"}),
            changes: serde_json::Value::Null,
            attempts: 1,
            updated_at: String::new(),
        };
        store.put_enrichment(&record).unwrap();
        assert_eq!(
            store.get_enrichment("youtube:a").unwrap().unwrap().matched["artist"],
            "X"
        );
        assert_eq!(store.count_enrichments("suggested").unwrap(), 1);
        assert_eq!(store.list_enrichments("suggested", 10, 0).unwrap().len(), 1);
        assert!(store
            .put_enrichment(&EnrichmentRecord {
                state: "bogus".into(),
                ..record
            })
            .is_err());
    }

    #[test]
    fn backlog_skips_complete_and_recorded_rows_and_resumes_by_cursor() {
        let (_dir, store) = store();
        store
            .save_library_tracks(&[
                yt("a", "", None),
                yt("b", "Artist", Some("Album")),
                yt("c", "Artist", None),
                yt("d", "", None),
            ])
            .unwrap();
        store
            .put_enrichment(&EnrichmentRecord {
                track_id: "youtube:d".into(),
                state: "nomatch".into(),
                matched: serde_json::Value::Null,
                changes: serde_json::Value::Null,
                attempts: 1,
                updated_at: String::new(),
            })
            .unwrap();
        let first = store.youtube_enrichment_backlog("", 1).unwrap();
        assert_eq!(first[0].id, "youtube:a");
        let next = store.youtube_enrichment_backlog("youtube:a", 10).unwrap();
        assert_eq!(
            next.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["youtube:c"]
        );
    }

    #[test]
    fn due_misses_stop_after_three_attempts_and_stale_edits_are_rejected() {
        let (_dir, store) = store();
        store.save_library_tracks(&[yt("a", "", None)]).unwrap();
        let row = store.get_track("youtube:a").unwrap().unwrap();
        store
            .edit_listing_metadata(&row.id, |m| {
                m["releaseDate"] = serde_json::json!("1998");
                true
            })
            .unwrap();
        assert!(store
            .edit_listing_metadata_checked(&row.id, Some(&row), |_| panic!("stale write"))
            .is_err());
        for attempts in [1, 3] {
            store
                .put_enrichment(&EnrichmentRecord {
                    track_id: row.id.clone(),
                    state: "nomatch".into(),
                    matched: Default::default(),
                    changes: Default::default(),
                    attempts,
                    updated_at: String::new(),
                })
                .unwrap();
            store
                .lock_connection()
                .unwrap()
                .execute(
                    "UPDATE catalog_enrichment SET updated_at='2000-01-01T00:00:00Z'",
                    [],
                )
                .unwrap();
            assert_eq!(
                store.youtube_enrichment_backlog("", 10).unwrap().len(),
                usize::from(attempts < 3)
            );
        }
    }

    #[test]
    fn edit_listing_metadata_can_blank_fields_that_cache_track_would_restore() {
        let (_dir, store) = store();
        store.save_library_tracks(&[yt("a", "", None)]).unwrap();
        store
            .edit_listing_metadata("youtube:a", |m| {
                m["artist"] = serde_json::json!("Found");
                m["album"] = serde_json::json!("Album");
                true
            })
            .unwrap();
        assert_eq!(
            store
                .get_track("youtube:a")
                .unwrap()
                .unwrap()
                .album
                .as_deref(),
            Some("Album")
        );
        store
            .edit_listing_metadata("youtube:a", |m| {
                m["artist"] = serde_json::json!("");
                m["album"] = serde_json::Value::Null;
                true
            })
            .unwrap();
        let track = store.get_track("youtube:a").unwrap().unwrap();
        assert_eq!((track.artist.as_str(), track.album), ("", None));
    }
}
