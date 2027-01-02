//! Catalog rows that exist only because a guest queued or saved a song: how many a guest may
//! cause, and removing the ones that came to nothing.

use super::*;

/// One marker per inserted row. A `library.` namespace, so cache cleanup leaves it.
const GUEST_ROWS: &str = "library.guest-rows.v1";
/// Catalog rows one guest may cause in all.
pub const GUEST_ROW_LIMIT: usize = 10_000;
/// A new row is left this long: it is queued right after it is made.
const GRACE_MINUTES: i64 = 60;
/// Rows looked at in one go; the rest follow next time.
const BATCH: usize = 50;

/// Everything the owner can change on a row, as one value. None once the listing is gone or
/// was joined to another recording.
fn row_state(conn: &Connection, id: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT json_array(c.metadata,c.in_library,r.favorite,r.manual_metadata)
         FROM catalog_listings c JOIN recordings r ON r.id=c.recording_id
         WHERE c.id=?1 AND c.recording_id=c.id",
        [id],
        |r| r.get(0),
    )
    .optional()
    .map_err(err)
}

/// Whether anything but the row itself and the guest caches names the id. Any text that
/// contains it counts, so a doubt keeps the row.
fn referenced(conn: &Connection, id: &str) -> Result<bool> {
    let tables: Vec<String> = conn
        .prepare_cached(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'
             AND name NOT IN ('catalog_listings','recordings','works','automation_change_feed')
             AND sql NOT LIKE 'CREATE VIRTUAL%'",
        )
        .map_err(err)?
        .query_map([], |r| r.get(0))
        .map_err(err)?
        .collect::<std::result::Result<_, _>>()
        .map_err(err)?;
    for table in tables {
        let columns: Vec<String> = conn
            .prepare_cached("SELECT name FROM pragma_table_info(?1)")
            .map_err(err)?
            .query_map([&table], |r| r.get(0))
            .map_err(err)?
            .collect::<std::result::Result<_, _>>()
            .map_err(err)?;
        let names_it = columns
            .iter()
            .map(|column| format!("instr(\"{column}\",?1)>0"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let guest_caches = if table == "provider_cache" {
            format!(
                " AND namespace NOT LIKE 'guest.%' AND namespace NOT IN ('{GUEST_ROWS}','{}')",
                ai_match::GUEST_SONGS
            )
        } else {
            String::new()
        };
        let found: bool = conn
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM \"{table}\" WHERE ({names_it}){guest_caches})"
                ),
                [id],
                |r| r.get(0),
            )
            .map_err(err)?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Remove up to `limit` rows a guest caused that nothing refers to and the host never
/// touched. Rows looked at and kept go to the back of the line.
fn drop_unused(conn: &Connection, added_before: &str, limit: usize) -> Result<usize> {
    let markers: Vec<(String, String)> = conn
        .prepare_cached(
            "SELECT key,payload FROM provider_cache
             WHERE namespace=?1 AND json_extract(payload,'$.added')<?2
             ORDER BY json_extract(payload,'$.checked'),key LIMIT ?3",
        )
        .map_err(err)?
        .query_map(params![GUEST_ROWS, added_before, limit as i64], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(err)?
        .collect::<std::result::Result<_, _>>()
        .map_err(err)?;
    let mut removed = 0;
    for (id, payload) in markers {
        let mut marker: serde_json::Value = decode(payload)?;
        let untouched = row_state(conn, &id)?.as_deref() == marker["state"].as_str();
        if untouched && marker["state"].is_string() && !referenced(conn, &id)? {
            conn.execute_batch("SAVEPOINT guest_row").map_err(err)?;
            // A reference the scan cannot see still refuses the removal.
            let gone = conn
                .execute("DELETE FROM catalog_listings WHERE id=?1", [&id])
                .and_then(|_| {
                    conn.execute(
                        "DELETE FROM recordings WHERE id=?1 AND NOT EXISTS(
                             SELECT 1 FROM catalog_listings WHERE recording_id=?1)",
                        [&id],
                    )
                })
                .and_then(|_| {
                    conn.execute(
                        "DELETE FROM works WHERE id='work:'||?1 AND NOT EXISTS(
                             SELECT 1 FROM recordings WHERE work_id='work:'||?1)",
                        [&id],
                    )
                });
            if gone.is_ok() {
                conn.execute(
                    "DELETE FROM provider_cache WHERE namespace=?1 AND key=?2",
                    params![GUEST_ROWS, id],
                )
                .map_err(err)?;
                conn.execute_batch("RELEASE guest_row").map_err(err)?;
                removed += 1;
                continue;
            }
            conn.execute_batch("ROLLBACK TO guest_row; RELEASE guest_row")
                .map_err(err)?;
        }
        marker["checked"] = serde_json::json!(chrono::Utc::now().to_rfc3339());
        conn.execute(
            "UPDATE provider_cache SET payload=?3 WHERE namespace=?1 AND key=?2",
            params![GUEST_ROWS, id, encode(&marker)?],
        )
        .map_err(err)?;
    }
    Ok(removed)
}

fn caused_by(conn: &Connection, guest: &str) -> Result<usize> {
    conn.query_row(
        "SELECT COUNT(*) FROM provider_cache WHERE namespace=?1 AND json_extract(payload,'$.guest')=?2",
        params![GUEST_ROWS, guest],
        |r| r.get::<_, i64>(0),
    )
    .map(|count| count as usize)
    .map_err(err)
}

fn older_than_grace() -> String {
    (chrono::Utc::now() - chrono::Duration::minutes(GRACE_MINUTES)).to_rfc3339()
}

/// Insert the row a guest's action needs, counted against that guest. A row already there is
/// left as it is and costs nothing.
pub(super) fn insert(conn: &Connection, track: &Track, guest: &str) -> Result<()> {
    let there: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM catalog_listings WHERE id=?1)",
            [&track.id],
            |r| r.get(0),
        )
        .map_err(err)?;
    if there {
        return Ok(());
    }
    // Looking for unused rows reads every table: here only at the limit, else in maintenance.
    if caused_by(conn, guest)? >= GUEST_ROW_LIMIT
        && drop_unused(conn, &older_than_grace(), BATCH)? == 0
    {
        return Err("Guest song limit".into());
    }
    upsert_track(conn, track, false)?;
    let marker = serde_json::json!({
        "guest": guest,
        "added": chrono::Utc::now().to_rfc3339(),
        "state": row_state(conn, &track.id)?,
    });
    conn.execute(
        "INSERT OR REPLACE INTO provider_cache(namespace,key,payload,expires_at)
         VALUES(?1,?2,?3,'9999-12-31T23:59:59Z')",
        params![GUEST_ROWS, track.id, encode(&marker)?],
    )
    .map_err(err)?;
    Ok(())
}

impl Store {
    /// A song a guest puts into a queue of the host needs a catalog row.
    pub fn ensure_listing_row(&self, track: &Track, guest: &str) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        insert(&tx, track, guest)?;
        tx.commit().map_err(err)
    }

    /// Part of ordinary maintenance: removed and failed queue entries leave no rows behind.
    pub fn drop_unused_guest_rows(&self) -> Result<usize> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let removed = drop_unused(&tx, &older_than_grace(), BATCH)?;
        tx.commit().map_err(err)?;
        Ok(removed)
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
    fn only_rows_nobody_uses_or_touched_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        store.save_track(&song(1)).unwrap();
        for n in 1..=5 {
            store.ensure_listing_row(&song(n), "guest").unwrap();
        }
        // 2 was never used; 3 is queued; 4 the host saved; 5 is in a playlist.
        store
            .set_json_preference(GUEST_PARTY_SONGS, &serde_json::json!(["itunes:3"]))
            .unwrap();
        store.set_favorite(&song(4), true).unwrap();
        let playlist = store.create_collection("Mine").unwrap().id;
        store.add_to_collection(&playlist, &[song(5)]).unwrap();
        assert_eq!(store.drop_unused_guest_rows().unwrap(), 0, "too new");
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE provider_cache SET payload=json_set(payload,'$.added','2000-01-01T00:00:00+00:00')
                 WHERE namespace=?1",
                [GUEST_ROWS],
            )
            .unwrap();
        assert_eq!(store.drop_unused_guest_rows().unwrap(), 1);
        assert!(store.get_track("itunes:2").unwrap().is_none());
        for n in [1, 3, 4, 5] {
            assert!(store.get_track(&song(n).id).unwrap().is_some(), "{n}");
        }
    }

    #[test]
    fn a_guest_causes_a_bounded_number_of_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        store.ensure_listing_row(&song(1), "guest").unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute(
                "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i+1 FROM n WHERE i<?2)
                 INSERT INTO provider_cache(namespace,key,payload,expires_at)
                 SELECT ?1,'x:'||i,json_object('guest','guest','added','9999'),'9999-12-31T23:59:59Z' FROM n",
                params![GUEST_ROWS, GUEST_ROW_LIMIT as i64],
            )
            .unwrap();
        assert!(store.ensure_listing_row(&song(2), "guest").is_err());
        assert!(store.get_track("itunes:2").unwrap().is_none());
        // One already there costs nothing, and another guest has their own count.
        store.ensure_listing_row(&song(1), "guest").unwrap();
        store.ensure_listing_row(&song(2), "other").unwrap();
    }
}
