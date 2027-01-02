//! Bounded, read-only owner-library evidence for the artist Places browser.
use super::{apply_hydration_metadata, err, track_entities, Result, Store, Track};
use rusqlite::params;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const MAX_CACHE_OFFSET: usize = 1000;
const MAX_CACHE_PAGE: usize = 101;
const MAX_MEMBERSHIP_IDS: usize = 150;

fn canonical_mbid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id)
}

#[derive(Default)]
struct MembershipEvidence {
    explicitly_saved: bool,
    eligible_refs: HashSet<String>,
    current_track_refs: HashSet<String>,
}

impl Store {
    /// Read raw candidates in key order using the cache namespace index. Misses
    /// keep their positions so callers can continue after an empty filtered page.
    pub fn cached_musicbrainz_artist_place_candidates(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Option<Value>>> {
        if offset > MAX_CACHE_OFFSET || !(1..=MAX_CACHE_PAGE).contains(&limit) {
            return Err("Invalid cached artist page".into());
        }
        let conn = self.lock_read_connection()?;
        let mut query = conn
            .prepare_cached(
                r#"SELECT key,
                    CASE WHEN julianday(expires_at)>julianday('now')
                        AND length(CAST(payload AS BLOB)) <= 262144 AND json_valid(payload)
                    THEN json_object(
                        'id', json_extract(payload,'$.id'),
                        'name', json_extract(payload,'$.name'),
                        'type', json_extract(payload,'$.type'),
                        'disambiguation', json_extract(payload,'$.disambiguation'),
                        'begin-area', json_extract(payload,'$."begin-area"'),
                        'area', json_extract(payload,'$.area'),
                        'country', json_extract(payload,'$.country'),
                        'life-span', json_extract(payload,'$."life-span"'),
                        'genres', json(CASE WHEN json_type(payload,'$.genres')='array'
                            AND length(CAST(json_extract(payload,'$.genres') AS BLOB)) <= 8192
                            THEN json_extract(payload,'$.genres') END),
                        'tags', json(CASE WHEN json_type(payload,'$.tags')='array'
                            AND length(CAST(json_extract(payload,'$.tags') AS BLOB)) <= 8192
                            THEN json_extract(payload,'$.tags') END)
                    ) END
                FROM provider_cache WHERE namespace='artists.profile.musicbrainz'
                ORDER BY key LIMIT ?1 OFFSET ?2"#,
            )
            .map_err(err)?;
        let rows = query
            .query_map(params![limit as i64, offset as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .map_err(err)?;
        rows.map(|row| {
            let (id, payload) = row.map_err(err)?;
            Ok(payload
                .filter(|payload| payload.len() <= 32768 && canonical_mbid(&id))
                .and_then(|payload| serde_json::from_str::<Value>(&payload).ok())
                .filter(|profile| profile["id"].as_str() == Some(id.as_str())))
        })
        .collect()
    }

    /// Probe the current saved rows and a bounded sample of current tracks from
    /// the existing artist projection. The latter can group by name, so a
    /// projected row alone is never proof of an exact MusicBrainz identity.
    pub fn musicbrainz_artist_library_membership(
        &self,
        artist_mbids: &[String],
    ) -> Result<HashSet<String>> {
        if artist_mbids.len() > MAX_MEMBERSHIP_IDS
            || artist_mbids.iter().any(|id| !canonical_mbid(id))
        {
            return Err("Invalid artist membership batch".into());
        }
        if artist_mbids.is_empty() {
            return Ok(HashSet::new());
        }
        let conn = self.lock_read_connection()?;
        let mut query = conn
            .prepare_cached(
                "WITH wanted(mbid, ref) AS (
                    SELECT DISTINCT value, 'artist:ref:musicbrainz:'||value FROM json_each(?1)
                 ),
                 confirmed(mbid, provider, provider_id) AS (
                    SELECT w.mbid, f.target_provider, f.target_id
                    FROM wanted w
                    CROSS JOIN artist_manual_links f ON f.source_provider='musicbrainz' AND f.source_id=w.mbid
                    CROSS JOIN artist_manual_links r ON r.source_provider=f.target_provider
                      AND r.source_id=f.target_id AND r.target_provider='musicbrainz' AND r.target_id=w.mbid
                    WHERE f.automatic_evidence IS NULL AND r.automatic_evidence IS NULL
                    UNION
                    SELECT w.mbid, r.provider, r.provider_artist_id
                    FROM wanted w
                    CROSS JOIN artist_mappings f ON f.provider='musicbrainz' AND f.provider_artist_id=w.mbid
                    CROSS JOIN artist_mappings r ON r.provider='discogs'
                      AND r.provider_artist_id=substr(f.artist_id,length('discogs:')+1)
                      AND f.artist_id='discogs:'||r.provider_artist_id
                      AND r.artist_id='musicbrainz:'||w.mbid
                    WHERE NOT EXISTS (
                        SELECT 1 FROM artist_manual_links l
                        WHERE l.source_provider='musicbrainz' AND l.source_id=w.mbid
                          AND l.target_provider='discogs' AND l.target_id<>r.provider_artist_id
                    ) AND NOT EXISTS (
                        SELECT 1 FROM artist_manual_links l
                        WHERE l.source_provider='discogs' AND l.source_id=r.provider_artist_id
                          AND l.target_provider='musicbrainz' AND l.target_id<>w.mbid
                    )
                 ),
                 refs(mbid, ref) AS (
                    SELECT mbid, ref FROM wanted
                    UNION ALL
                    SELECT c.mbid, 'artist:ref:'||c.provider||':'||c.provider_id
                    FROM confirmed c
                    WHERE NOT EXISTS (
                        SELECT 1 FROM artist_manual_unlinks u
                        WHERE u.first_provider=min('musicbrainz',c.provider)
                          AND u.second_provider=max('musicbrainz',c.provider)
                          AND u.first_id=CASE WHEN c.provider<'musicbrainz' THEN c.provider_id ELSE c.mbid END
                          AND u.second_id=CASE WHEN c.provider<'musicbrainz' THEN c.mbid ELSE c.provider_id END
                    )
                 )
                 SELECT refs.mbid, refs.ref,
                    EXISTS(SELECT 1 FROM library_entity_saves s
                        WHERE s.id=refs.ref AND s.kind='artist' AND s.explicit_saved=1),
                    (SELECT json_group_array(json_array(json(c.metadata),r.manual_metadata)) FROM (
                        SELECT t.listing_id FROM library_entity_tracks t
                        WHERE t.entity_id=refs.ref
                        ORDER BY t.position,t.listing_id LIMIT 6
                     ) t
                        JOIN catalog_listings c ON c.id=t.listing_id
                        JOIN recordings r ON r.id=c.recording_id
                        WHERE c.in_library=1
                          AND length(CAST(c.metadata AS BLOB))<=16384 AND json_valid(c.metadata)
                          AND length(CAST(r.manual_metadata AS BLOB))<=16384 AND json_valid(r.manual_metadata))
                 FROM refs",
            )
            .map_err(err)?;
        let ids = serde_json::to_string(artist_mbids).map_err(err)?;
        let mut rows = query.query([ids]).map_err(err)?;
        let mut evidence = HashMap::<String, MembershipEvidence>::new();
        while let Some(row) = rows.next().map_err(err)? {
            let group = evidence.entry(row.get(0).map_err(err)?).or_default();
            group.eligible_refs.insert(row.get(1).map_err(err)?);
            group.explicitly_saved |= row.get::<_, bool>(2).map_err(err)?;
            if group.explicitly_saved {
                continue;
            }
            let raw: String = row.get(3).map_err(err)?;
            let tracks: Vec<Value> = serde_json::from_str(&raw).map_err(err)?;
            for (track, manual) in tracks
                .into_iter()
                .filter_map(|raw| serde_json::from_value::<(Track, String)>(raw).ok())
            {
                // The projection can still point to the previous credit. Use the
                // same manual overlay as Library before treating any ID as evidence.
                let values = (track.favorite, track.disposition.clone(), manual);
                let Ok((track, _)) = apply_hydration_metadata(track, values) else {
                    continue;
                };
                group.current_track_refs.extend(
                    track_entities(&track)
                        .into_iter()
                        .filter(|entity| entity.kind == "artist")
                        .map(|entity| entity.id),
                );
            }
        }
        Ok(evidence
            .into_iter()
            .filter_map(|(mbid, proof)| {
                (proof.explicitly_saved
                    || !proof.eligible_refs.is_disjoint(&proof.current_track_refs))
                .then_some(mbid)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{
        artist_links::Decision,
        library::{LibraryArtistCredit, LibraryEntity},
    };
    use burrata_core::artist_ref::ArtistRef;
    use serde_json::json;

    const A: &str = "10000000-0000-4000-8000-000000000001";
    const B: &str = "10000000-0000-4000-8000-000000000002";
    const C: &str = "10000000-0000-4000-8000-000000000003";

    fn db() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        (dir, store)
    }

    fn saved_artist(store: &Store, provider: &str, id: &str, name: &str) -> LibraryEntity {
        store
            .save_library_artist(
                serde_json::from_value(json!({
                    "kind":"artist","name":name,"provider":provider,"providerId":id
                }))
                .unwrap(),
            )
            .unwrap()
    }

    #[test]
    fn places_membership_rechecks_current_exact_artist_evidence() {
        let (_dir, store) = db();
        let saved = saved_artist(&store, "musicbrainz", A, "Same name");
        let wanted = [A.into(), B.into(), C.into()];
        assert_eq!(
            store
                .musicbrainz_artist_library_membership(&wanted)
                .unwrap(),
            HashSet::from([A.to_owned()])
        );
        let track = |id: &str, artist: &str, provenance| Track {
            id: format!("local:{id}"),
            provider: "local".into(),
            provider_id: id.into(),
            title: id.into(),
            artist: artist.into(),
            provenance,
            ..Default::default()
        };
        // The ordinary projection may group this name-only track with the
        // saved MusicBrainz entry, but that is not exact library evidence.
        store
            .save_track(&track("name-only", "Same name", json!({})))
            .unwrap();
        store
            .save_track(&track(
                "embedded",
                "Exact performer",
                json!({
                    "embeddedIdentifiers":{"musicbrainzArtistId":B}
                }),
            ))
            .unwrap();
        store.refresh_library_entities_if_dirty().unwrap();
        assert_eq!(
            store
                .musicbrainz_artist_library_membership(&wanted)
                .unwrap(),
            HashSet::from([A.to_owned(), B.to_owned()])
        );

        store.remove_library_entity_save(&saved.id).unwrap();
        assert!(store.library_entities_dirty().unwrap());
        assert_eq!(
            store
                .musicbrainz_artist_library_membership(&wanted)
                .unwrap(),
            HashSet::from([B.to_owned()])
        );
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE catalog_listings SET in_library=0 WHERE id='local:embedded'",
                [],
            )
            .unwrap();
        assert!(store
            .musicbrainz_artist_library_membership(&wanted)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn places_membership_honors_credit_and_artist_edits_before_projection_refresh() {
        let (_dir, store) = db();
        let mut track = Track {
            id: "local:embedded-credit".into(),
            provider: "local".into(),
            provider_id: "embedded-credit".into(),
            artist: "Same name".into(),
            title: "Fixture recording".into(),
            provenance: json!({"embeddedIdentifiers":{"musicbrainzArtistId":A}}),
            ..Default::default()
        };
        store.save_track(&track).unwrap();
        saved_artist(&store, "musicbrainz", C, "Same name");
        store.refresh_library_entities_if_dirty().unwrap();
        let wanted = [A.to_owned(), B.to_owned(), C.to_owned()];
        let members = || {
            store
                .musicbrainz_artist_library_membership(&wanted)
                .unwrap()
        };
        let with_embedded_credit = HashSet::from([A.to_owned(), C.to_owned()]);
        let only_explicit_save = HashSet::from([C.to_owned()]);
        assert_eq!(members(), with_embedded_credit);

        // The manually entered name could also describe another artist. It
        // supplies neither the old embedded ID nor a new identity by name.
        store
            .update_library_artist_credits(
                &track.id,
                vec![LibraryArtistCredit {
                    name: "Same name".into(),
                    role: "artist".into(),
                }],
            )
            .unwrap();
        assert!(store.library_entities_dirty().unwrap());
        assert_eq!(members(), only_explicit_save);
        assert!(store.library_entities_dirty().unwrap());

        store
            .update_library_artist_credits(&track.id, Vec::new())
            .unwrap();
        assert_eq!(members(), with_embedded_credit);

        track.artist = "Same Name".into();
        store.update_track(&track).unwrap();
        assert_eq!(members(), only_explicit_save);
        track.artist.clear();
        assert!(store.update_track(&track).unwrap().artist.is_empty());
        assert_eq!(members(), only_explicit_save);
        assert!(store.library_entities_dirty().unwrap());
    }

    #[test]
    fn places_membership_requires_unambiguous_links_and_respects_unlink() {
        let (_dir, store) = db();
        saved_artist(&store, "spotify", "FixtureArtist", "Same name");
        saved_artist(&store, "discogs", "123", "Discogs artist");
        let mb = ArtistRef {
            provider: "musicbrainz".into(),
            id: A.into(),
        };
        let spotify = ArtistRef {
            provider: "spotify".into(),
            id: "FixtureArtist".into(),
        };
        let wanted = [A.into(), B.into(), C.into()];
        store
            .set_artist_override(&mb, &spotify, Decision::Link)
            .unwrap();
        assert!(store
            .musicbrainz_artist_library_membership(&wanted)
            .unwrap()
            .is_empty());

        store
            .set_artist_override(&spotify, &mb, Decision::Link)
            .unwrap();
        store
            .save_artist_mapping("musicbrainz", B, "discogs:123")
            .unwrap();
        store
            .save_artist_mapping("discogs", "123", &format!("musicbrainz:{B}"))
            .unwrap();
        store
            .save_artist_mapping("musicbrainz", C, "discogs:123")
            .unwrap();
        assert_eq!(
            store
                .musicbrainz_artist_library_membership(&wanted)
                .unwrap(),
            HashSet::from([A.to_owned(), B.to_owned()])
        );
        store
            .set_artist_override(&spotify, &mb, Decision::Unlink)
            .unwrap();
        assert_eq!(
            store
                .musicbrainz_artist_library_membership(&wanted)
                .unwrap(),
            HashSet::from([B.to_owned()])
        );
    }

    #[test]
    fn places_cache_preserves_raw_positions_without_serving_expired_or_wrong_id_rows() {
        let (_dir, store) = db();
        let namespace = "artists.profile.musicbrainz";
        store
            .set_provider_cache(namespace, A, &json!({"id":A,"name":"Expired"}), 0)
            .unwrap();
        let expires_at: String = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT expires_at FROM provider_cache WHERE namespace=?1 AND key=?2",
                params![namespace, A],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(expires_at, "1970-01-01T00:00:00+00:00");
        assert!(store
            .cached_musicbrainz_artist_profiles_for_name("Expired")
            .unwrap()
            .is_empty());
        store
            .set_provider_cache(namespace, B, &json!({"id":A,"name":"Wrong key"}), 60)
            .unwrap();
        let profile = json!({
            "id":C,"name":"Independent", "begin-area":{"id":B,"name":"Place"},
            "area":{"id":A,"name":"Other place"},"biography":"Not a Places field",
            "tags":[{"name":"folk rock","count":2}], "genres":[{"name":"folk","count":1}]
        });
        store
            .set_provider_cache(namespace, C, &profile, 60)
            .unwrap();
        assert_eq!(
            store
                .cached_musicbrainz_artist_place_candidates(0, 2)
                .unwrap(),
            vec![None, None]
        );
        let page = store
            .cached_musicbrainz_artist_place_candidates(2, 2)
            .unwrap();
        let row = page[0].as_ref().unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(row["begin-area"], profile["begin-area"]);
        assert_eq!(row["area"], profile["area"]);
        assert_eq!(row["tags"], profile["tags"]);
        assert_eq!(row["genres"], profile["genres"]);
        assert!(row.get("biography").is_none());
    }
}
