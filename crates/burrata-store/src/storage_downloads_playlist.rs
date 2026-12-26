//! Keep the Downloads playlist's legacy membership and ordered occurrences in sync.
use super::*;
use std::collections::BTreeMap;

pub(super) fn append_ordered_download(tx: &Transaction<'_>, listing_id: &str) -> Result<()> {
    let changed = tx.execute(
        "INSERT INTO playlist_ordered_entries(collection_id,position,listing_id,occurrence_id)
         SELECT ?1, (SELECT COALESCE(MAX(position),-1)+1 FROM playlist_ordered_entries WHERE collection_id=?1), l.id, ?3
         FROM catalog_listings l WHERE l.id=?2
           AND EXISTS(SELECT 1 FROM playlist_ordered_collections WHERE collection_id=?1)
           AND NOT EXISTS(
               SELECT 1 FROM playlist_ordered_entries e JOIN catalog_listings other ON other.id=e.listing_id
               WHERE e.collection_id=?1 AND other.recording_id=l.recording_id
           )",
        params![DOWNLOADS_COLLECTION_ID, listing_id, uuid::Uuid::new_v4().to_string()],
    ).map_err(err)?;
    if changed != 0 {
        sync_downloads_occurrences(tx)?;
    }
    Ok(())
}

fn sync_downloads_occurrences(tx: &Transaction<'_>) -> Result<()> {
    let rows = ordered_occurrence_rows(tx, DOWNLOADS_COLLECTION_ID)?;
    sync_hierarchy_occurrences(tx, DOWNLOADS_COLLECTION_ID, &rows)
}

/// Preserve all existing occurrences, including intentionally repeated tracks.
/// The ordered side is authoritative for its existing entries; only absent
/// recording identities are appended from legacy membership.
pub(super) fn reconcile_ordered_downloads(tx: &Transaction<'_>) -> Result<usize> {
    let ordered: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM playlist_ordered_collections WHERE collection_id=?1)",
            [DOWNLOADS_COLLECTION_ID],
            |row| row.get(0),
        )
        .map_err(err)?;
    if !ordered {
        return Ok(0);
    }

    tx.execute(
        "INSERT OR IGNORE INTO collection_members(collection_id,recording_id,position)
         SELECT ?1,l.recording_id,MIN(e.position)
         FROM playlist_ordered_entries e JOIN catalog_listings l ON l.id=e.listing_id
         WHERE e.collection_id=?1 GROUP BY l.recording_id",
        [DOWNLOADS_COLLECTION_ID],
    )
    .map_err(err)?;
    let missing = {
        let mut statement = tx.prepare(
            "SELECT l.id FROM collection_members m
             JOIN catalog_listings l ON l.id=(
                 SELECT candidate.id FROM catalog_listings candidate
                 WHERE candidate.recording_id=m.recording_id
                 ORDER BY (candidate.id<>candidate.recording_id), candidate.rowid LIMIT 1
             )
             WHERE m.collection_id=?1 AND NOT EXISTS(
                 SELECT 1 FROM playlist_ordered_entries e JOIN catalog_listings other ON other.id=e.listing_id
                 WHERE e.collection_id=?1 AND other.recording_id=m.recording_id
             )
             ORDER BY m.position,m.recording_id",
        ).map_err(err)?;
        let rows = statement
            .query_map([DOWNLOADS_COLLECTION_ID], |row| row.get::<_, String>(0))
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?
    };
    if missing.is_empty() {
        return Ok(0);
    }
    let tail: i64 = tx.query_row(
        "SELECT COALESCE(MAX(position),-1) FROM playlist_ordered_entries WHERE collection_id=?1",
        [DOWNLOADS_COLLECTION_ID], |row| row.get(0),
    ).map_err(err)?;
    let mut insert = tx.prepare(
        "INSERT INTO playlist_ordered_entries(collection_id,position,listing_id,occurrence_id) VALUES(?1,?2,?3,?4)",
    ).map_err(err)?;
    for (index, listing_id) in missing.iter().enumerate() {
        let position = tail
            .checked_add(index as i64 + 1)
            .ok_or("Downloads playlist position exceeded the safe limit")?;
        insert
            .execute(params![
                DOWNLOADS_COLLECTION_ID,
                position,
                listing_id,
                uuid::Uuid::new_v4().to_string()
            ])
            .map_err(err)?;
    }
    drop(insert);
    sync_downloads_occurrences(tx)?;
    Ok(missing.len())
}

#[derive(Debug, PartialEq, Eq)]
struct AssetStamp {
    id: String,
    path: String,
    hash: String,
}

fn member_assets(
    conn: &Connection,
    listing_id: Option<&str>,
) -> Result<BTreeMap<String, Vec<AssetStamp>>> {
    let mut statement = conn.prepare(
        "SELECT m.recording_id,a.id,a.path,a.hash FROM collection_members m
         JOIN local_assets a ON a.recording_id=m.recording_id
         WHERE m.collection_id=?1 AND (?2 IS NULL OR m.recording_id=(SELECT recording_id FROM catalog_listings WHERE id=?2))
         ORDER BY m.recording_id,a.id",
    ).map_err(err)?;
    let mut rows = statement
        .query(params![DOWNLOADS_COLLECTION_ID, listing_id])
        .map_err(err)?;
    let mut assets = BTreeMap::<_, Vec<_>>::new();
    while let Some(row) = rows.next().map_err(err)? {
        assets
            .entry(row.get::<_, String>(0).map_err(err)?)
            .or_default()
            .push(AssetStamp {
                id: row.get(1).map_err(err)?,
                path: row.get(2).map_err(err)?,
                hash: row.get(3).map_err(err)?,
            });
    }
    Ok(assets)
}

/// Never call with a database lock held: a granted folder's file is opened
/// through its host.
fn definitely_absent(path: &str) -> bool {
    // A host cannot tell a removed document from a lost permission.
    if burrata_core::local_source::is_saf(Path::new(path)) {
        return false;
    }
    std::fs::metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPageAvailability {
    track_id: String,
    local_availability: &'static str,
    asset_id: String,
    local_path: Option<String>,
}

impl Store {
    pub fn check_downloads_page(
        &self,
        track_ids: &[String],
    ) -> Result<Vec<DownloadPageAvailability>> {
        if track_ids.len() > 200 || track_ids.iter().any(|id| id.len() > 4096) {
            return Err("Downloads availability checks accept at most 200 visible tracks".into());
        }
        if track_ids.is_empty() {
            return Ok(Vec::new());
        }
        let candidates = {
            let conn = self.lock_connection()?;
            let mut statement = conn
                .prepare(
                    "SELECT l.id,a.id,a.path FROM json_each(?1) ids
                 JOIN catalog_listings l ON l.id=ids.value
                 JOIN collection_members m ON m.collection_id=?2 AND m.recording_id=l.recording_id
                 JOIN local_assets a ON a.recording_id=l.recording_id
                 LEFT JOIN settings s ON s.key='preferredAsset.' || l.recording_id
                 ORDER BY l.id,(s.value IS NOT json_quote(a.id)),a.rowid",
                )
                .map_err(err)?;
            let rows = statement
                .query_map(
                    params![encode(&track_ids)?, DOWNLOADS_COLLECTION_ID],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .map_err(err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(err)?
        };

        let mut result = Vec::new();
        for (track_id, group) in candidates
            .chunk_by(|left, right| left.0 == right.0)
            .map(|group| (&group[0].0, group))
        {
            let mut all_missing = true;
            let mut present = None;
            for (_, asset_id, path) in group {
                if burrata_core::local_source::is_saf(Path::new(path)) {
                    if burrata_core::local_source::is_file(Path::new(path)) {
                        present = Some((asset_id.clone(), path.clone()));
                        break;
                    }
                    all_missing = false;
                    continue;
                }
                match std::fs::metadata(path) {
                    Ok(metadata) if metadata.is_file() => {
                        present = Some((asset_id.clone(), path.clone()));
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    _ => all_missing = false,
                }
            }
            if let Some((asset_id, path)) = present {
                result.push(DownloadPageAvailability {
                    track_id: track_id.clone(),
                    local_availability: "available",
                    asset_id,
                    local_path: Some(path),
                });
            } else if all_missing {
                result.push(DownloadPageAvailability {
                    track_id: track_id.clone(),
                    local_availability: "missing",
                    asset_id: group[0].1.clone(),
                    local_path: None,
                });
            }
        }
        Ok(result)
    }

    pub fn remove_missing_downloads(&self, listing_id: Option<&str>) -> Result<usize> {
        self.remove_missing_downloads_observed(listing_id, || ())
    }

    fn remove_missing_downloads_observed(
        &self,
        listing_id: Option<&str>,
        after_probe: impl FnOnce(),
    ) -> Result<usize> {
        let _permit = self.try_library_write()?;
        let before = {
            let mut conn = self.lock_connection()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(err)?;
            reconcile_ordered_downloads(&tx)?;
            let snapshot = member_assets(&tx, listing_id)?;
            tx.commit().map_err(err)?;
            snapshot
        };
        let absent: Vec<_> = before
            .iter()
            .filter(|(_, assets)| assets.iter().all(|asset| definitely_absent(&asset.path)))
            .map(|(recording, _)| recording.as_str())
            .collect();
        if absent.is_empty() {
            return Ok(0);
        }
        after_probe();
        let mut conn = self.lock_connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let current = member_assets(&tx, listing_id)?;
        let recordings: Vec<_> = absent
            .into_iter()
            .filter(|id| current.get(*id) == before.get(*id))
            .collect();
        if recordings.is_empty() {
            return Ok(0);
        }
        let keys = encode(&recordings)?;
        let ordered_removed = tx.execute(
            "DELETE FROM playlist_ordered_entries WHERE collection_id=?1
             AND listing_id IN (SELECT id FROM catalog_listings WHERE recording_id IN (SELECT value FROM json_each(?2)))",
            params![DOWNLOADS_COLLECTION_ID, keys],
        ).map_err(err)?;
        tx.execute(
            "DELETE FROM collection_members WHERE collection_id=?1 AND recording_id IN (SELECT value FROM json_each(?2))",
            params![DOWNLOADS_COLLECTION_ID, keys],
        ).map_err(err)?;
        if ordered_removed != 0 {
            sync_downloads_occurrences(&tx)?;
        }
        tx.commit().map_err(err)?;
        Ok(recordings.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn downloaded(store: &Store, root: &Path, name: &str) -> LocalAsset {
        let path = root.join(format!("{name}.flac"));
        std::fs::write(&path, name.as_bytes()).unwrap();
        let track = Track {
            id: format!("catalog:{name}"),
            provider: "catalog".into(),
            provider_id: name.into(),
            artist: "Artist".into(),
            title: name.into(),
            provenance: serde_json::json!({"publicationJobId":name}),
            ..Track::default()
        };
        let asset: LocalAsset = serde_json::from_value(serde_json::json!({
            "id":name, "recordingId":track.id, "path":path, "hash":name,
            "sourceCodec":"flac", "finalCodec":"flac", "processing":"fixture", "track":track,
        }))
        .unwrap();
        store.save_asset(&asset).unwrap();
        asset
    }

    #[test]
    fn downloads_reconciles_both_sides_without_reordering_existing_occurrences() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("test.sqlite")).unwrap();
        store.ensure_downloads_collection().unwrap();
        let a = downloaded(&store, directory.path(), "one");
        let b = downloaded(&store, directory.path(), "two");
        let c = downloaded(&store, directory.path(), "three");
        store
            .replace_playlist_entries(DOWNLOADS_COLLECTION_ID, &[a.track.clone(), a.track.clone()])
            .unwrap();
        let initial = store
            .list_playlist_occurrences(DOWNLOADS_COLLECTION_ID)
            .unwrap();
        {
            let conn = store.lock_connection().unwrap();
            conn.execute(
                "DELETE FROM collection_members WHERE collection_id=?1",
                [DOWNLOADS_COLLECTION_ID],
            )
            .unwrap();
            add_downloads_track(&conn, &b.track).unwrap();
        }
        // A previously recorded missing file still belongs in the playlist.
        std::fs::remove_file(&b.path).unwrap();
        {
            let mut conn = store.lock_connection().unwrap();
            let tx = conn.transaction().unwrap();
            assert_eq!(reconcile_ordered_downloads(&tx).unwrap(), 1);
            tx.commit().unwrap();
        }
        store.add_asset_to_downloads(&c).unwrap();
        store.add_asset_to_downloads(&c).unwrap();
        let after = store
            .list_playlist_occurrences(DOWNLOADS_COLLECTION_ID)
            .unwrap();
        assert_eq!(&after[..2], initial.as_slice());
        assert_eq!(
            after
                .iter()
                .map(|row| row.listing_id.as_str())
                .collect::<Vec<_>>(),
            [
                a.track.id.as_str(),
                a.track.id.as_str(),
                b.track.id.as_str(),
                c.track.id.as_str()
            ]
        );
        assert_eq!(
            member_assets(&store.lock_connection().unwrap(), None)
                .unwrap()
                .len(),
            3
        );
    }

    /// Opens one granted-folder path; every other one is unreachable.
    struct OneDocument(std::path::PathBuf);
    impl burrata_core::local_source::LocalSourceOpener for OneDocument {
        fn open(&self, path: &str) -> std::io::Result<std::fs::File> {
            if path == "saf://s7/song.flac" {
                std::fs::File::open(&self.0)
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            }
        }
    }

    /// Opens one granted-folder path; every other one is unreachable.
    struct OneDocument(std::path::PathBuf);
    impl burrata_core::local_source::LocalSourceOpener for OneDocument {
        fn open(&self, path: &str) -> std::io::Result<std::fs::File> {
            if path == "saf://s7/song.flac" {
                std::fs::File::open(&self.0)
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            }
        }
    }

    #[test]
    fn a_record_that_moved_after_its_check_is_not_removed() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("test.sqlite")).unwrap();
        let asset = downloaded(&store, directory.path(), "moved");
        std::fs::remove_file(&asset.path).unwrap();
        assert!(store
            .remove_checked_missing_track_file_record(
                &asset.track.id,
                &asset.id,
                "burrata-missing://moved",
            )
            .is_err());
        assert!(store.get_asset_by_id(&asset.id).unwrap().is_some());
        store
            .remove_checked_missing_track_file_record(&asset.track.id, &asset.id, &asset.path)
            .unwrap();
        assert!(store.get_asset_by_id(&asset.id).unwrap().is_none());
    }

    #[test]
    fn a_granted_folder_download_is_not_cleaned_up_as_missing() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("test.sqlite")).unwrap();
        store.ensure_downloads_collection().unwrap();
        let asset = downloaded(&store, directory.path(), "song");
        let other = downloaded(&store, directory.path(), "unreachable");
        store
            .replace_playlist_entries(
                DOWNLOADS_COLLECTION_ID,
                &[asset.track.clone(), other.track.clone()],
            )
            .unwrap();
        for (id, path) in [
            (&asset.id, "saf://s7/song.flac"),
            (&other.id, "saf://s7/unreachable.flac"),
        ] {
            store
                .lock_connection()
                .unwrap()
                .execute("UPDATE local_assets SET path=?1 WHERE id=?2", [path, id])
                .unwrap();
        }
        burrata_core::local_source::set_opener(std::sync::Arc::new(OneDocument(
            asset.path.clone().into(),
        )));
        let states = store
            .check_downloads_page(&[asset.track.id.clone(), other.track.id.clone()])
            .unwrap();
        // The unreachable one is neither available nor known to be gone.
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].local_availability, "available");
        assert_eq!(store.remove_missing_downloads(None).unwrap(), 0);
    }

    #[test]
    fn downloads_remove_missing_preserves_the_library_other_copies_and_raced_changes() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("test.sqlite")).unwrap();
        store.ensure_downloads_collection().unwrap();
        let first = downloaded(&store, directory.path(), "first");
        let second = downloaded(&store, directory.path(), "second");
        let third = downloaded(&store, directory.path(), "third");
        store
            .replace_playlist_entries(
                DOWNLOADS_COLLECTION_ID,
                &[
                    first.track.clone(),
                    second.track.clone(),
                    third.track.clone(),
                ],
            )
            .unwrap();
        let other_playlist = store.create_collection("Other").unwrap();
        store
            .replace_playlist_entries(&other_playlist.id, &[first.track.clone()])
            .unwrap();

        let mut alternate = second.clone();
        alternate.id = "second-copy".into();
        let alternate_path = directory.path().join("second-copy.flac");
        std::fs::write(&alternate_path, b"second copy").unwrap();
        alternate.path = alternate_path.to_string_lossy().into_owned();
        store.save_asset(&alternate).unwrap();
        for file in [&first.path, &second.path, &third.path] {
            std::fs::remove_file(file).unwrap();
        }
        let states = store
            .check_downloads_page(&[first.track.id.clone(), second.track.id.clone()])
            .unwrap();
        assert_eq!(states.len(), 2);
        assert_eq!(states[0].local_availability, "missing");
        assert_eq!(states[1].asset_id, alternate.id);

        let new_path = directory.path().join("relinked.flac");
        std::fs::write(&new_path, b"third").unwrap();
        let removed = store
            .remove_missing_downloads_observed(None, || {
                // The explicit relink validates ownership and the missing old
                // path. A snapshot save cannot authorize a path change.
                store
                    .locate_missing_track_file(
                        &third.track.id,
                        &third.id,
                        &new_path.to_string_lossy(),
                        &third.hash,
                    )
                    .unwrap();
                assert!(store.save_asset(&third).is_err());
            })
            .unwrap();
        assert_eq!(
            store.get_asset_by_id(&third.id).unwrap().unwrap().path,
            new_path.to_string_lossy()
        );
        assert_eq!(removed, 1);
        assert_eq!(
            store
                .list_playlist_occurrences(DOWNLOADS_COLLECTION_ID)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            store
                .list_playlist_occurrences(&other_playlist.id)
                .unwrap()
                .len(),
            1
        );
        assert!(store.get_track(&first.track.id).unwrap().is_some());
        assert!(store.get_asset_by_id(&first.id).unwrap().is_some());
    }

    #[test]
    fn relink_round_trip_invalidates_the_original_download_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&directory.path().join("test.sqlite")).unwrap();
        let stale = downloaded(&store, directory.path(), "round-trip");
        let other = directory.path().join("other.flac");
        let original = Path::new(&stale.path);
        for (from, to) in [(original, other.as_path()), (other.as_path(), original)] {
            std::fs::rename(from, to).unwrap();
            store
                .locate_missing_track_file(
                    &stale.track.id,
                    &stale.id,
                    &to.to_string_lossy(),
                    &stale.hash,
                )
                .unwrap();
        }
        assert!(store.save_asset(&stale).is_err());
        let current = store.get_asset_by_id(&stale.id).unwrap().unwrap();
        assert_eq!(current.path, stale.path);
        assert_eq!(current.hash, stale.hash);
        assert!(current.track.provenance["fileRevision"].is_string());
        store.save_asset(&current).unwrap();
    }
}
