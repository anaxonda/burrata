//! Dry-run planning for adding tracks to a playlist (moved verbatim from the app).
use crate::{models::Track, storage::Store};

pub fn playlist_dry_run_additions(
    store: &Store,
    playlist_id: &str,
    tracks: &[Track],
    copy_snapshot: Option<&[Track]>,
) -> Result<Vec<String>, String> {
    let requested: Vec<_> = tracks.iter().map(|track| track.id.as_str()).collect();
    let base: Vec<_> = copy_snapshot
        .unwrap_or_default()
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    let membership = copy_snapshot.is_none().then_some(playlist_id);
    store.with_backup_connection(|conn| {
        let mut statement = conn.prepare(
            "WITH snapshot(recording_id) AS MATERIALIZED (
                SELECT COALESCE(l.recording_id,json_each.value) FROM json_each(?3)
                LEFT JOIN catalog_listings l ON l.id=json_each.value
             )
             SELECT l.id,l.recording_id,
               EXISTS(SELECT 1 FROM collection_members m WHERE m.collection_id=?2 AND m.recording_id=l.recording_id)
               OR EXISTS(SELECT 1 FROM snapshot WHERE snapshot.recording_id=l.recording_id)
             FROM json_each(?1) requested JOIN catalog_listings l ON l.id=requested.value
             ORDER BY requested.key",
        ).map_err(|error| error.to_string())?;
        let rows = statement.query_map(
            rusqlite::params![serde_json::json!(requested).to_string(), membership, serde_json::json!(base).to_string()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?)),
        ).map_err(|error| error.to_string())?;
        let mut additions = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            let (listing, recording, already_present) = row.map_err(|error| error.to_string())?;
            if !already_present && seen.insert(recording) {
                additions.push(listing);
            }
        }
        Ok(additions)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_playlist_additions_preserve_rows_and_dedupe_recordings() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("dry-run.sqlite")).unwrap();
        let playlist = store.create_collection("Existing").unwrap();
        let track = |id: &str| Track {
            id: format!("catalog:{id}"),
            provider: "catalog".into(),
            provider_id: id.into(),
            title: id.into(),
            ..Track::default()
        };
        let present = track("present");
        let absent = track("absent");
        let alias = track("alias");
        for entry in [&present, &absent, &alias] {
            store.save_track(entry).unwrap();
        }
        store
            .add_to_collection(&playlist.id, std::slice::from_ref(&present))
            .unwrap();
        store
            .merge_recordings(&absent.id, std::slice::from_ref(&alias.id))
            .unwrap();
        let entries = [present.clone(), absent.clone(), alias];
        assert_eq!(
            playlist_dry_run_additions(&store, &playlist.id, &entries, None).unwrap(),
            [absent.id.clone()]
        );
        assert_eq!(
            playlist_dry_run_additions(
                &store,
                &playlist.id,
                &entries,
                Some(std::slice::from_ref(&absent))
            )
            .unwrap(),
            [present.id]
        );
        assert_eq!(
            store
                .list_tracks("collection", Some(&playlist.id))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(store.list_collections().unwrap().len(), 1);
    }
}
