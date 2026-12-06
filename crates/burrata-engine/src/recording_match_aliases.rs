//! App adapter for the pure candidate-scoped name alias logic in
//! `burrata_core`. Only the Store-backed profile lookup lives here.
use burrata_core::models::{Candidate, Track};
use burrata_store::storage::Store;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

pub use burrata_core::recording_match_aliases::scoped_name_alias_with_lookup;

/// Return a temporary candidate-specific artist variant when both the saved
/// primary artist and candidate primary artist are exact names on one uniquely
/// identified cached MusicBrainz artist profile. Caller still applies normal
/// title/runtime/release evidence to this variant.
pub fn scoped_name_alias(store: &Store, track: &Track, candidate: &Candidate) -> Option<Track> {
    let mut cached = HashMap::<String, Arc<[Value]>>::new();
    scoped_name_alias_with_lookup(track, candidate, &mut |name: &str| {
        let key = name.trim().to_ascii_lowercase();
        cached
            .entry(key)
            .or_insert_with(|| {
                store
                    .cached_musicbrainz_artist_profiles_for_name(name)
                    .unwrap_or_default()
                    .into()
            })
            .clone()
    })
    .map(|(track, _)| track)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cached_profile(store: &Store, id: &str) {
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                id,
                &json!({
                    "id": id,
                    "name": "Lakis Halkias",
                    "aliases": [{"name":"Lakis Chalkias"}]
                }),
                3600,
            )
            .unwrap();
    }

    fn test_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&dir.path().join("aliases.sqlite")).unwrap();
        (dir, store)
    }

    #[test]
    fn cached_unique_profile_produces_only_a_temporary_primary_artist_variant() {
        let (_dir, store) = test_store();
        let id = "612d1573-bdea-4657-bfc9-f78593c9ab09";
        cached_profile(&store, id);
        let track = Track {
            artist: "Lakis Chalkias".into(),
            title: "To Miroloi tis Manas (feat. Ensemble 127.626)".into(),
            ..Track::default()
        };
        let candidate = Candidate {
            title: "To Miroloi tis Manas".into(),
            source_metadata: Some(json!({"artists":["Lakis Halkias", "Ensemble 127.626"]})),
            ..Candidate::default()
        };
        let variant = scoped_name_alias(&store, &track, &candidate).unwrap();
        assert_eq!(variant.artist, "Lakis Halkias");
        assert_eq!(variant.title, track.title);
        assert_eq!(track.artist, "Lakis Chalkias");
        assert_eq!(track.title, "To Miroloi tis Manas (feat. Ensemble 127.626)");
    }

    #[test]
    fn ambiguous_cached_profiles_do_not_produce_an_alias() {
        let (_dir, store) = test_store();
        cached_profile(&store, "612d1573-bdea-4657-bfc9-f78593c9ab09");
        cached_profile(&store, "712d1573-bdea-4657-bfc9-f78593c9ab09");
        let track = Track {
            artist: "Lakis Chalkias".into(),
            ..Track::default()
        };
        let candidate = Candidate {
            source_metadata: Some(json!({"artists":["Lakis Halkias", "Ensemble 127.626"]})),
            ..Candidate::default()
        };
        assert!(scoped_name_alias(&store, &track, &candidate).is_none());
    }
}
