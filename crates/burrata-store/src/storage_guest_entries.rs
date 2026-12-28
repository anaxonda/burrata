//! Playlist entries a guest added. They stay ordinary playlist rows, but never
//! count as the host sharing that listing: a public id saved by a guest must
//! not open the host's own file, edit or lyrics for it.
//!
//! Keyed by playlist and listing, so reordering, rewrites and undo keep it.
//! `guest=0` records that the host added the same listing again.
use super::*;
use std::collections::HashSet;

impl Store {
    /// Listings of this playlist that only a guest put there.
    pub fn guest_playlist_entry_ids(&self, collection_id: &str) -> Result<HashSet<String>> {
        let conn = self.lock_read_connection()?;
        let mut statement = conn
            .prepare_cached(
                "SELECT listing_id FROM playlist_guest_entries WHERE collection_id=?1 AND guest=1",
            )
            .map_err(err)?;
        let rows = statement
            .query_map([collection_id], |row| row.get(0))
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Call before a guest adds these listings. One that is already there on
    /// the host's account keeps its standing.
    pub fn mark_guest_playlist_entries(
        &self,
        collection_id: &str,
        listing_ids: &[String],
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        // Ordered rows name exact listings; a legacy member set does not.
        Self::ensure_playlist_occurrence_ids_in(&tx, collection_id)?;
        for listing in listing_ids {
            tx.execute(
                "INSERT INTO playlist_guest_entries(collection_id,listing_id,guest)
                 SELECT ?1,?2,1 WHERE NOT EXISTS(SELECT 1 FROM playlist_ordered_entries
                     WHERE collection_id=?1 AND listing_id=?2)
                 ON CONFLICT(collection_id,listing_id) DO UPDATE SET guest=1",
                params![collection_id, listing],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    /// The host added these listings to the playlist themselves.
    pub fn clear_guest_playlist_entries(
        &self,
        collection_id: &str,
        listing_ids: &[String],
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        for listing in listing_ids {
            Self::clear_guest_entry_in(&tx, collection_id, listing)?;
        }
        tx.commit().map_err(err)
    }

    pub(super) fn clear_guest_entry_in(
        tx: &Connection,
        collection_id: &str,
        listing: &str,
    ) -> Result<()> {
        tx.execute(
            "UPDATE playlist_guest_entries SET guest=0 WHERE collection_id=?1 AND listing_id=?2",
            params![collection_id, listing],
        )
        .map_err(err)?;
        Ok(())
    }

    /// A copy of a playlist keeps who added what. Call before filling the copy.
    pub fn copy_guest_playlist_entries(&self, from: &str, to: &str) -> Result<()> {
        self.lock_connection()?
            .execute(
                "INSERT OR REPLACE INTO playlist_guest_entries(collection_id,listing_id,guest)
                 SELECT ?2,listing_id,guest FROM playlist_guest_entries WHERE collection_id=?1",
                params![from, to],
            )
            .map(|_| ())
            .map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            provider: "fixture".into(),
            provider_id: id.trim_start_matches("fixture:").into(),
            title: id.into(),
            ..Default::default()
        }
    }

    fn granted(store: &Store, id: &str) -> bool {
        store.track_in_shared_playlists(id, None).unwrap()
    }

    #[test]
    fn failed_host_origin_update_rolls_back_membership_and_guest_flags() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        let playlist = store.create_collection("Mix").unwrap().id;
        let tracks = ["fixture:first", "fixture:second"].map(track);
        let ids = tracks.each_ref().map(|track| track.id.clone());
        store.mark_guest_playlist_entries(&playlist, &ids).unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER refuse_origin BEFORE UPDATE ON playlist_guest_entries
             WHEN NEW.listing_id='fixture:second' BEGIN SELECT RAISE(ABORT,'origin failed'); END;",
            )
            .unwrap();
        for unique in [false, true] {
            let result = if unique {
                store.add_imports_to_collection(&playlist, &tracks)
            } else {
                store.append_import_entries(&playlist, &tracks)
            };
            assert!(result.unwrap_err().contains("origin failed"));
            assert!(store
                .list_playlist_occurrences(&playlist)
                .unwrap()
                .is_empty());
            assert_eq!(
                store.guest_playlist_entry_ids(&playlist).unwrap(),
                HashSet::from(ids.clone())
            );
            let count: i64 = store
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM collection_members WHERE collection_id=?1",
                    [&playlist],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 0);
        }
    }

    #[test]
    fn a_guest_entry_never_grants_through_rewrites_copies_or_new_ids() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        let playlist = store.create_collection("Mix").unwrap().id;
        let [mine, theirs] = ["fixture:host", "fixture:guest"].map(track);
        store
            .add_to_collection(&playlist, std::slice::from_ref(&mine))
            .unwrap();
        // The playlist is still an unordered member set here.
        store
            .mark_guest_playlist_entries(&playlist, &[mine.id.clone(), theirs.id.clone()])
            .unwrap();
        store
            .add_to_collection(&playlist, std::slice::from_ref(&theirs))
            .unwrap();
        assert!(
            granted(&store, &mine.id),
            "the host's entry keeps its grant"
        );
        assert!(!granted(&store, &theirs.id));

        // Reorder, remove, put back and delete/restore keep the mark.
        assert!(store.move_playlist_occurrence(&playlist, 1, 0).unwrap());
        assert!(!granted(&store, &theirs.id));
        store
            .replace_playlist_entries(&playlist, std::slice::from_ref(&mine))
            .unwrap();
        store
            .replace_playlist_entries(&playlist, &[theirs.clone(), mine.clone()])
            .unwrap();
        assert!(!granted(&store, &theirs.id));
        store.delete_collection(&playlist).unwrap();
        store.restore_collection(&playlist).unwrap();
        assert!(!granted(&store, &theirs.id));

        let copy = store.create_collection("Copy").unwrap().id;
        store.copy_guest_playlist_entries(&playlist, &copy).unwrap();
        store
            .replace_playlist_entries(&copy, std::slice::from_ref(&theirs))
            .unwrap();
        assert!(!granted(&store, &theirs.id));

        // The host adding it, here or elsewhere, shares it.
        let own = store.create_collection("Own").unwrap().id;
        store
            .add_to_collection(&own, std::slice::from_ref(&theirs))
            .unwrap();
        assert!(granted(&store, &theirs.id));
        store.delete_collection(&own).unwrap();
        assert!(!granted(&store, &theirs.id));
        store
            .clear_guest_playlist_entries(&playlist, std::slice::from_ref(&theirs.id))
            .unwrap();
        assert!(granted(&store, &theirs.id));
    }
}
