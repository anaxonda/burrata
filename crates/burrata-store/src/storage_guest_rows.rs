//! Catalog rows a guest causes by queueing or saving a song that is not shared with them: how
//! many one guest may cause. Rows are never removed because of guests.

use super::*;

/// One marker per guest and song, so the same song is counted once. A `library.` namespace, so
/// cache cleanup leaves it.
const GUEST_ROWS: &str = "library.guest-rows.v1";
/// How many songs each guest has marked, so the limit is checked without counting markers.
const GUEST_ROW_COUNTS: &str = "library.guest-row-counts.v1";
/// Songs not shared with a guest that the guest may add in all.
pub const GUEST_ROW_LIMIT: usize = 10_000;

/// Make the row a guest's add of an unshared song needs, and count the song against that
/// guest. Neither the count nor a refusal depends on whether the host had the row already:
/// the limit is checked first, and a song is counted either way.
pub(super) fn insert(conn: &Connection, track: &Track, guest: &str) -> Result<()> {
    let count: i64 = conn
        .query_row(
            "SELECT CAST(payload AS INTEGER) FROM provider_cache WHERE namespace=?1 AND key=?2",
            params![GUEST_ROW_COUNTS, guest],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?
        .unwrap_or(0);
    if count >= GUEST_ROW_LIMIT as i64 {
        return Err("Guest song limit".into());
    }
    let new = conn
        .execute(
            "INSERT OR IGNORE INTO provider_cache(namespace,key,payload,expires_at)
             VALUES(?1,?2,'1','9999-12-31T23:59:59Z')",
            params![GUEST_ROWS, encode(&[guest, track.id.as_str()])?],
        )
        .map_err(err)?;
    if new > 0 {
        conn.execute(
            "INSERT OR REPLACE INTO provider_cache(namespace,key,payload,expires_at)
             VALUES(?1,?2,?3,'9999-12-31T23:59:59Z')",
            params![GUEST_ROW_COUNTS, guest, (count + 1).to_string()],
        )
        .map_err(err)?;
    }
    insert_missing_listings(conn, [track])
}

impl Store {
    /// A song a guest puts into a queue of the host needs a catalog row. For songs not shared
    /// with the guest; a shared one has its row.
    pub fn ensure_listing_row(&self, track: &Track, guest: &str) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        insert(&tx, track, guest)?;
        tx.commit().map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(n: usize) -> Track {
        Track {
            id: format!("itunes:{n}"),
            provider: "itunes".into(),
            provider_id: n.to_string(),
            title: "Song".into(),
            artist: "Artist".into(),
            ..Default::default()
        }
    }

    #[test]
    fn at_the_limit_every_unshared_song_is_refused_alike() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        // The host has song 1 already: it counts like any other, and only once.
        store.save_track(&song(1)).unwrap();
        store.ensure_listing_row(&song(1), "guest").unwrap();
        store.ensure_listing_row(&song(1), "guest").unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE provider_cache SET payload=?3 WHERE namespace=?1 AND key=?2",
                params![GUEST_ROW_COUNTS, "guest", (GUEST_ROW_LIMIT - 1).to_string()],
            )
            .unwrap();
        store.ensure_listing_row(&song(2), "guest").unwrap();
        let had = store.ensure_listing_row(&song(1), "guest").unwrap_err();
        let had_not = store.ensure_listing_row(&song(3), "guest").unwrap_err();
        assert_eq!(had.to_string(), had_not.to_string());
        assert!(store.get_track("itunes:3").unwrap().is_none());
        store.ensure_listing_row(&song(3), "other").unwrap();
    }
}
