//! A playlist's rows in source order without hydrating them, so that a page
//! costs what it shows. Both halves follow `list_tracks("collection", …)`:
//! same rows, order and playlist positions.
use super::*;

/// One row of a playlist, before hydration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionEntry {
    listing_id: String,
    /// The id the hydrated track carries.
    pub track_id: String,
    /// Set in ordered playlists only.
    position: Option<i64>,
}

impl Store {
    pub fn collection_entries(&self, collection_id: &str) -> Result<Vec<CollectionEntry>> {
        let conn = self.lock_read_connection()?;
        let active: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1 AND deleted_at IS NULL)",
                [collection_id],
                |row| row.get(0),
            )
            .map_err(err)?;
        if !active {
            return Err("Collection not found or deleted".into());
        }
        let ordered = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM playlist_ordered_collections WHERE collection_id=?1)",
                [collection_id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false);
        let sql = if ordered {
            "SELECT l.id,json_extract(l.metadata,'$.id'),e.position FROM playlist_ordered_entries e JOIN catalog_listings l ON l.id=e.listing_id WHERE e.collection_id=?1 ORDER BY e.position"
        } else {
            "SELECT l.id,json_extract(l.metadata,'$.id'),NULL FROM catalog_listings l JOIN collection_members m ON l.recording_id=m.recording_id WHERE m.collection_id=?1 AND l.id=l.recording_id ORDER BY m.position,l.rowid"
        };
        let mut statement = conn.prepare(sql).map_err(err)?;
        let rows = statement
            .query_map([collection_id], |row| {
                Ok(CollectionEntry {
                    listing_id: row.get(0)?,
                    track_id: row.get(1)?,
                    position: row.get(2)?,
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// The hydrated tracks of these rows, in the order given. A listing removed
    /// since the rows were read is left out.
    pub fn collection_entry_tracks(&self, entries: &[CollectionEntry]) -> Result<Vec<Track>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let wanted = serde_json::to_string(
            &entries
                .iter()
                .map(|entry| entry.listing_id.as_str())
                .collect::<Vec<_>>(),
        )
        .map_err(err)?;
        let conn = self.lock_read_connection()?;
        let found = {
            let mut statement = conn
                .prepare_cached(
                    "SELECT id,metadata FROM catalog_listings WHERE id IN (SELECT value FROM json_each(?1))",
                )
                .map_err(err)?;
            let rows = statement
                .query_map([wanted], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(err)?;
            rows.collect::<std::result::Result<HashMap<_, _>, _>>()
                .map_err(err)?
        };
        let (raws, positions): (Vec<String>, Vec<Option<i64>>) = entries
            .iter()
            .filter_map(|entry| {
                found
                    .get(&entry.listing_id)
                    .map(|raw| (raw.clone(), entry.position))
            })
            .unzip();
        let mut tracks = self.hydrate_reading(conn, raws)?;
        for (track, position) in tracks.iter_mut().zip(positions) {
            let Some(position) = position else { continue };
            if !track.provenance.is_object() {
                track.provenance = serde_json::json!({});
            }
            track.provenance["playlistPosition"] = serde_json::json!(position + 1);
        }
        Ok(tracks)
    }
}
