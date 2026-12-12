//! One shared step that turns a radio-identified song (artist and title from
//! the station, no catalog ids, no performer credits) into a catalog recording
//! before it is saved, liked, queued or played. Every device runs it through the
//! same function, so a saved radio song has the credits the playback identity
//! policy needs wherever it was saved. It uses MusicBrainz, which needs no
//! account, with Deezer (also no account) as the fallback; the identity policy itself is unchanged: a recording is adopted only
//! when exactly one candidate matches the visible artist, title and (when known)
//! ISRC, album and length.
use burrata_core::{matching::normalize, models::Track};
use burrata_providers::{
    acquisition::AcquisitionManager,
    artists::ArtistService,
    connections::ConnectionManager,
    discovery::{DiscoveryRequest, DiscoveryService},
};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    /// Not a radio song, or it already has catalog credits.
    NotNeeded,
    /// The catalog recording to use instead, linked back to the radio observation.
    Resolved(Box<Track>),
    /// Nothing matched confidently; the song stays as it is and needs a source.
    Unresolved(String),
}

/// A radio song the catalog has not verified.
pub fn needs_resolution(track: &Track) -> bool {
    track.provider == "radio_song" && track.provenance["catalog"]["verified"] != true
}

fn credit_names(track: &Track) -> Vec<String> {
    let mut names = vec![normalize(&track.artist)];
    if let Some(credits) = track.provenance["catalog"]["artists"].as_array() {
        names.extend(
            credits
                .iter()
                .filter_map(|c| c["name"].as_str())
                .map(normalize),
        );
    }
    names
}

/// The single catalog recording among `rows` that is confidently the radio song, or why none is.
pub fn pick(radio: &Track, rows: &[Track]) -> Result<Track, String> {
    pick_from(radio, rows, "musicbrainz")
}

/// Same policy against one provider's rows (MusicBrainz first, Deezer as the no-account fallback).
pub fn pick_from(radio: &Track, rows: &[Track], provider: &str) -> Result<Track, String> {
    let wanted_title = normalize(&radio.title);
    let wanted_artist = normalize(&radio.artist);
    let wanted_album = radio
        .album
        .as_deref()
        .map(normalize)
        .filter(|a| !a.is_empty());
    let mut matches: Vec<&Track> = rows
        .iter()
        .filter(|row| {
            row.provider == provider
                && row.provenance["catalog"]["verified"] == true
                && normalize(&row.title) == wanted_title
                && credit_names(row).contains(&wanted_artist)
                && match (radio.duration_seconds, row.duration_seconds) {
                    (Some(a), Some(b)) => (a - b).abs() <= 3.0,
                    _ => true,
                }
        })
        .collect();
    if let Some(isrc) = radio.isrc.as_deref() {
        let exact: Vec<&Track> = matches
            .iter()
            .copied()
            .filter(|row| {
                row.isrc.as_deref() == Some(isrc)
                    || row.provenance["catalog"]["isrcs"]
                        .as_array()
                        .is_some_and(|l| l.iter().any(|v| v == isrc))
            })
            .collect();
        if !exact.is_empty() {
            matches = exact;
        }
    }
    let mut distinct: Vec<&Track> = Vec::new();
    for row in matches {
        if !distinct
            .iter()
            .any(|seen| seen.provider_id == row.provider_id)
        {
            distinct.push(row);
        }
    }
    if distinct.len() > 1 {
        if let Some(album) = &wanted_album {
            let same: Vec<&Track> = distinct
                .iter()
                .copied()
                .filter(|row| row.album.as_deref().map(normalize).as_ref() == Some(album))
                .collect();
            if same.len() == 1 {
                distinct = same;
            }
        }
    }
    match distinct.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err("No catalog recording matches this song".into()),
        _ => Err("More than one catalog recording matches this song".into()),
    }
}

/// The catalog recording with a link back to the radio observation.
pub fn link_back(radio: &Track, mut catalog: Track) -> Track {
    if catalog.album.is_none() {
        catalog.album = radio.album.clone();
    }
    if !catalog.provenance.is_object() {
        catalog.provenance = json!({});
    }
    catalog.provenance["radioObservation"] = json!({
        "trackId": radio.id,
        "stationId": radio.provenance["radioStationId"],
        "stationName": radio.provenance["radioStationName"],
        "observedAt": radio.provenance["radioObservedAt"],
        "confidence": radio.provenance["radioMetadataConfidence"],
    });
    catalog
}

/// Search MusicBrainz for the radio song and adopt the one confident match (cached in the catalog).
pub async fn resolve(
    store: &Arc<Store>,
    artists: &Arc<ArtistService>,
    acquisition: &Arc<AcquisitionManager>,
    connections: &Arc<ConnectionManager>,
    radio: &Track,
) -> Resolution {
    if !needs_resolution(radio) {
        return Resolution::NotNeeded;
    }
    if radio.artist.trim().is_empty() || radio.title.trim().is_empty() {
        return Resolution::Unresolved("The station gave no artist or title".into());
    }
    let discovery = DiscoveryService::new(
        artists.clone(),
        acquisition.clone(),
        store.clone(),
        connections.clone(),
    );
    let mut last = String::from("No catalog recording matches this song");
    for (source, query) in [
        (
            "musicbrainz",
            format!(
                "artist:\"{}\" AND recording:\"{}\"",
                radio.artist.replace(['"', '\\'], " "),
                radio.title.replace(['"', '\\'], " ")
            ),
        ),
        ("deezer", format!("{} {}", radio.artist, radio.title)),
    ] {
        let pages = discovery
            .async_shared_search(DiscoveryRequest {
                query,
                source_ids: vec![source.into()],
                kinds: vec!["track".into()],
                cursor: None,
                limit: Some(25),
                isrc: None,
                exact_video_url: false,
                uploaded: None,
            })
            .await;
        let rows: Vec<Track> = pages
            .iter()
            .flat_map(|p| p.results.iter().filter_map(|r| r.track.clone()))
            .collect();
        if rows.is_empty() && pages.iter().any(|p| !p.warnings.is_empty()) {
            last = "The catalog could not be reached".into();
            continue;
        }
        match pick_from(radio, &rows, source) {
            Ok(catalog) => {
                let linked = link_back(radio, catalog);
                return match store.cache_track(&linked) {
                    Ok(saved) => Resolution::Resolved(Box::new(saved)),
                    Err(error) => Resolution::Unresolved(error),
                };
            }
            Err(reason) => last = reason,
        }
    }
    Resolution::Unresolved(last)
}

/// Resolve every saved radio song (library and favorites) and merge it into its catalog recording, keeping
/// favorites, playlists and shortlist state. Returns (migrated, still unresolved titles).
pub async fn migrate_saved(
    store: &Arc<Store>,
    artists: &Arc<ArtistService>,
    acquisition: &Arc<AcquisitionManager>,
    connections: &Arc<ConnectionManager>,
) -> (usize, Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    let mut saved = Vec::new();
    for view in ["library", "favorites"] {
        for track in store.list_tracks(view, None).unwrap_or_default() {
            if needs_resolution(&track) && seen.insert(track.id.clone()) {
                saved.push(track);
            }
        }
    }
    let (mut migrated, mut unresolved) = (0, Vec::new());
    for radio in saved {
        match resolve(store, artists, acquisition, connections, &radio).await {
            Resolution::Resolved(catalog)
                if store
                    .merge_recordings(&catalog.id, std::slice::from_ref(&radio.id))
                    .is_ok() =>
            {
                migrated += 1
            }
            _ => unresolved.push(format!("{} - {}", radio.artist, radio.title)),
        }
    }
    (migrated, unresolved)
}

/// The JSON a tool returns for a resolution.
pub fn to_json(resolution: &Resolution) -> Value {
    match resolution {
        Resolution::NotNeeded => json!({"status":"notNeeded"}),
        Resolution::Resolved(track) => json!({"status":"resolved","track":track}),
        Resolution::Unresolved(reason) => json!({"status":"unresolved","reason":reason}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radio() -> Track {
        Track {
            id: "radio_song:abc".into(),
            provider: "radio_song".into(),
            title: "Thick As Thieves".into(),
            artist: "Natalie Merchant".into(),
            album: Some("Ophelia".into()),
            provenance: json!({"radioStationId":"main","radioObservedAt":"2026-12-12T00:00:00Z"}),
            ..Default::default()
        }
    }

    fn recording(id: &str, title: &str, artist: &str, album: &str, seconds: f64) -> Track {
        Track {
            id: format!("musicbrainz:{id}"),
            provider: "musicbrainz".into(),
            provider_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: Some(album.into()),
            duration_seconds: Some(seconds),
            provenance: json!({"catalog":{"verified":true,"artists":[{"provider":"musicbrainz","id":"a","name":artist}]}}),
            ..Default::default()
        }
    }

    #[test]
    fn adopts_the_single_matching_recording_and_links_back() {
        let rows = [
            recording(
                "r1",
                "Thick as Thieves",
                "Natalie Merchant",
                "Ophelia",
                250.0,
            ),
            recording("r2", "Other Song", "Natalie Merchant", "Ophelia", 200.0),
        ];
        let catalog = pick(&radio(), &rows).unwrap();
        assert_eq!(catalog.provider_id, "r1");
        let linked = link_back(&radio(), catalog);
        assert_eq!(
            linked.provenance["radioObservation"]["trackId"],
            "radio_song:abc"
        );
        assert_eq!(linked.provenance["catalog"]["verified"], true);
        assert!(!needs_resolution(&linked));
    }

    #[test]
    fn refuses_when_nothing_or_several_recordings_match() {
        assert!(pick(
            &radio(),
            &[recording(
                "r1",
                "Different",
                "Natalie Merchant",
                "Ophelia",
                200.0
            )]
        )
        .is_err());
        assert!(pick(
            &radio(),
            &[recording(
                "r1",
                "Thick As Thieves",
                "Someone Else",
                "Ophelia",
                250.0
            )]
        )
        .is_err());
        let two = [
            recording("r1", "Thick As Thieves", "Natalie Merchant", "Live", 250.0),
            recording("r2", "Thick As Thieves", "Natalie Merchant", "Other", 251.0),
        ];
        assert_eq!(
            pick(&radio(), &two).unwrap_err(),
            "More than one catalog recording matches this song"
        );
    }

    #[test]
    fn the_album_breaks_a_tie_and_the_length_rules_out_a_different_cut() {
        let rows = [
            recording("r1", "Thick As Thieves", "Natalie Merchant", "Live", 250.0),
            recording(
                "r2",
                "Thick As Thieves",
                "Natalie Merchant",
                "Ophelia",
                251.0,
            ),
        ];
        assert_eq!(pick(&radio(), &rows).unwrap().provider_id, "r2");
        let mut timed = radio();
        timed.duration_seconds = Some(400.0);
        assert!(pick(&timed, &rows).is_err());
    }

    #[test]
    fn deezer_rows_are_matched_by_the_same_policy() {
        let mut row = recording(
            "d1",
            "Thick As Thieves",
            "Natalie Merchant",
            "Ophelia",
            250.0,
        );
        row.provider = "deezer".into();
        assert!(pick(&radio(), std::slice::from_ref(&row)).is_err());
        assert_eq!(
            pick_from(&radio(), &[row], "deezer").unwrap().provider_id,
            "d1"
        );
    }

    #[test]
    fn only_unverified_radio_songs_need_resolution() {
        assert!(needs_resolution(&radio()));
        assert!(!needs_resolution(&recording("r1", "T", "A", "B", 1.0)));
    }
}
