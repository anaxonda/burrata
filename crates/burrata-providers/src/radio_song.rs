//! One shared step that turns a radio-identified song (artist and title from
//! the station, no catalog ids, no performer credits) into a catalog recording
//! before it is saved, liked, queued or played. Every device runs it through the
//! same function, so a saved radio song has the credits the playback identity
//! policy needs wherever it was saved. It uses MusicBrainz, which needs no
//! account, with Deezer (also no account) as the fallback; the identity policy itself is unchanged: a recording is adopted only
//! when exactly one candidate matches the visible artist, title and (when known)
//! ISRC, album and length.
use crate::{
    acquisition::AcquisitionManager,
    artists::ArtistService,
    connections::ConnectionManager,
    discovery::{DiscoveryRequest, DiscoveryService},
};
use burrata_core::{matching::normalize, models::Track};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

/// The catalog answered and has no such recording.
pub const NO_MATCH: &str = "No catalog recording matches this song";
/// The catalog answered with several recordings that fit equally well.
pub const SEVERAL_MATCHES: &str = "More than one catalog recording matches this song";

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
        [] => Err(NO_MATCH.into()),
        _ => Err(SEVERAL_MATCHES.into()),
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
    let discovery = DiscoveryService::new(
        artists.clone(),
        acquisition.clone(),
        store.clone(),
        connections.clone(),
    );
    resolve_with_discovery(store, &discovery, radio, None).await
}

pub(crate) async fn resolve_with_discovery(
    store: &Store,
    discovery: &DiscoveryService,
    radio: &Track,
    source_timeout: Option<Duration>,
) -> Resolution {
    if !needs_resolution(radio) {
        return Resolution::NotNeeded;
    }
    // Tests and offline runs set this so a save never reaches the catalog providers.
    if std::env::var_os("BURRATA_NO_RADIO_RESOLUTION").is_some() {
        return Resolution::Unresolved("Radio song resolution is turned off".into());
    }
    if radio.artist.trim().is_empty() || radio.title.trim().is_empty() {
        return Resolution::Unresolved("The station gave no artist or title".into());
    }
    let mut last = String::from(NO_MATCH);
    let mut unreachable = false;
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
        let request = DiscoveryRequest {
            query,
            source_ids: vec![source.into()],
            kinds: vec!["track".into()],
            cursor: None,
            limit: Some(25),
            isrc: None,
            exact_video_url: false,
            uploaded: None,
        };
        let (pages, _) = match source_timeout {
            Some(timeout) => {
                discovery
                    .async_shared_search_with_deadline(request, timeout)
                    .await
            }
            None => discovery.async_shared_search(request).await,
        };
        let rows: Vec<Track> = pages
            .iter()
            .flat_map(|p| p.results.iter().filter_map(|r| r.track.clone()))
            .collect();
        if rows.is_empty() && pages.iter().any(|p| !p.warnings.is_empty()) {
            unreachable = true;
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
    // "No match" and "several" are only answers once every catalog was asked.
    if unreachable && (last == NO_MATCH || last == SEVERAL_MATCHES) {
        last = "The catalog could not be reached".into();
    }
    Resolution::Unresolved(last)
}
