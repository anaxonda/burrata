//! Album-level crosswalk from a request's album (Deezer, Spotify, MusicBrainz,
//! catalogue rows) to the matching YouTube Music album.
//!
//! The album is mapped once (an album search plus one album page, no audio) and
//! verified by title, artist, track count and the per-track runtime list. Each
//! track then maps by position to its album-audio (ATV) video id, which is an
//! exact official release: no search and no fingerprint. Mappings persist per
//! album under a versioned cache namespace; a stored mapping is re-validated
//! against every request, so a stale or wrong verdict is never trusted.

use crate::{artists::ArtistReleaseRef, models::Track, Store};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const CACHE: &str = "playback.youtube-music-album-crosswalk.v1";
pub(crate) const MAPPING_VERSION: u32 = 3;
const MAPPING_TTL_SECONDS: u64 = 30 * 24 * 3600;
const NEGATIVE_TTL_SECONDS: u64 = 12 * 3600;
/// Per-track runtime tolerance (seconds) between request and YouTube Music.
pub const RUNTIME_TOLERANCE_SECONDS: f64 = 2.0;
const MAX_CANDIDATE_ALBUMS: usize = 3;

/// What the request says about its album.
#[derive(Debug, Clone, PartialEq)]
pub struct AlbumRequest {
    pub album: String,
    pub artist: String,
    pub performer: String,
    pub versions: Vec<String>,
    pub position: u32,
    pub title: String,
    pub duration: f64,
    pub total: Option<u32>,
    /// Runtimes of every album track in order, when the request carries them.
    pub durations: Option<Vec<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MappedTrack {
    pub position: u32,
    pub title: String,
    /// Credited artist of this row; version 2 mappings bind it so a cached
    /// positive is re-checked against the request's artist.
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub versions: Vec<String>,
    pub duration: Option<f64>,
    pub video_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumMapping {
    pub version: u32,
    pub browse_id: String,
    pub title: String,
    pub artist: String,
    pub tracks: Vec<MappedTrack>,
}

#[async_trait]
pub trait AlbumSource: Send + Sync {
    async fn search(&self, query: &str) -> Result<Vec<ArtistReleaseRef>, String>;
    async fn tracks(&self, release: &ArtistReleaseRef) -> Result<Vec<Track>, String>;
}

/// Production source: anonymous YouTube Music album search and album page.
pub struct YoutubeMusicAlbums<'a>(pub &'a Store);

#[async_trait]
impl AlbumSource for YoutubeMusicAlbums<'_> {
    async fn search(&self, query: &str) -> Result<Vec<ArtistReleaseRef>, String> {
        crate::youtube_music::catalog::search_albums(self.0, query, 0, 6)
            .await
            .map(|(rows, _)| rows)
    }
    async fn tracks(&self, release: &ArtistReleaseRef) -> Result<Vec<Track>, String> {
        crate::youtube_music::catalog::release_tracks(self.0, release).await
    }
}

pub fn request_for(track: &Track) -> Option<AlbumRequest> {
    if track.local_path.is_some()
        || track.playback_range.is_some()
        || track.provenance["userSelectedSource"].as_bool() == Some(true)
        || track.provenance["explicitSourceLock"].as_bool() == Some(true)
        || track.disc_number.is_some_and(|disc| disc > 1)
        || track.disc_total.is_some_and(|total| total > 1)
    {
        return None;
    }
    let album = track.album.as_deref()?.trim().to_owned();
    let artist = track
        .album_artist
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&track.artist)
        .trim()
        .to_owned();
    let position = track.track_number.filter(|position| *position >= 1)?;
    let duration = track
        .duration_seconds
        .filter(|duration| duration.is_finite() && *duration > 0.0)?;
    if album.is_empty() || artist.is_empty() || track.title.trim().is_empty() {
        return None;
    }
    let durations = track.provenance["albumTrackDurations"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .map(|row| {
                    row.as_f64()
                        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                })
                .collect::<Option<Vec<_>>>()
        });
    Some(AlbumRequest {
        album,
        artist,
        performer: track.artist.clone(),
        versions: versions(track),
        position,
        title: track.title.clone(),
        duration,
        total: track
            .track_total
            .filter(|total| *total >= 1)
            .or_else(|| durations.as_ref().map(|rows| rows.len() as u32)),
        durations,
    })
}

fn album_key(request: &AlbumRequest) -> String {
    names_key(&request.album, &request.artist)
}

pub(crate) fn names_key(album: &str, artist: &str) -> String {
    format!(
        "album:{}|{}",
        crate::matching::normalize(album),
        crate::source_fallback::normalize_artist_credit(artist)
    )
}

/// Negative verdicts depend on what the request knew (count, runtimes), so a
/// request with more evidence is never blocked by an earlier weaker failure.
fn negative_key(request: &AlbumRequest) -> String {
    let durations = request
        .durations
        .as_ref()
        .map(|rows| {
            rows.iter()
                .map(|seconds| format!("{}", seconds.round() as i64))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    format!(
        "{}|none{MAPPING_VERSION}|{}|{:?}|{:?}|{:?}|{}|{:?}|{durations}",
        album_key(request),
        request.position,
        request.performer,
        request.title,
        request.versions,
        request.duration,
        request.total
    )
}

fn same_title(request: &str, listed: &str) -> bool {
    let (request, listed) = (
        crate::matching::normalize(request),
        crate::matching::normalize(listed),
    );
    if request.is_empty() || listed.is_empty() {
        return false;
    }
    request == listed
        || request
            .strip_prefix(&listed)
            .is_some_and(|rest| rest.starts_with(' '))
        || listed
            .strip_prefix(&request)
            .is_some_and(|rest| rest.starts_with(' '))
}

fn versions(track: &Track) -> Vec<String> {
    use burrata_core::recording_identity::{canonical_version_key, parse_recording_text};
    let parsed = parse_recording_text(&track.title);
    let mut labels: Vec<_> = parsed
        .semantic_versions()
        .chain(track.version.as_deref())
        .map(canonical_version_key)
        .filter(|key| !key.is_empty())
        .collect();
    labels.sort();
    labels.dedup();
    labels
}

fn row_artist(track: &Track) -> &str {
    if track.provenance["inheritedArtist"] == true {
        ""
    } else {
        &track.artist
    }
}

fn row_artist_agrees(request_artist: &str, row_artist: &str) -> bool {
    let request = crate::source_fallback::normalize_artist_credit(request_artist);
    !request.is_empty() && request == crate::source_fallback::normalize_artist_credit(row_artist)
}

fn artist_overlaps(request: &str, release: &ArtistReleaseRef, tracks: &[Track]) -> bool {
    let request = format!(
        " {} ",
        crate::source_fallback::normalize_artist_credit(request)
    );
    release
        .credits
        .iter()
        .map(|credit| credit.name.as_str())
        .chain(tracks.iter().map(|track| track.artist.as_str()))
        .chain(
            tracks
                .iter()
                .filter_map(|track| track.album_artist.as_deref()),
        )
        .any(|name| {
            let name = crate::source_fallback::normalize_artist_credit(name);
            !name.is_empty() && request.contains(&format!(" {name} "))
        })
}

/// Verify a candidate YouTube Music album against the request and build the
/// positional mapping. Returns `None` on any mismatch (title, artist, track
/// count, runtimes), so an album with a bonus track never maps.
pub fn verify(
    request: &AlbumRequest,
    release: &ArtistReleaseRef,
    tracks: &[Track],
) -> Option<AlbumMapping> {
    if tracks.is_empty()
        || crate::matching::normalize(&release.title) != crate::matching::normalize(&request.album)
        || !artist_overlaps(&request.artist, release, tracks)
    {
        return None;
    }
    // Rows must be complete and consecutively numbered from one.
    if tracks.iter().enumerate().any(|(index, row)| {
        row.track_number != Some(index as u32 + 1)
            || row
                .track_total
                .is_some_and(|total| total as usize != tracks.len())
    }) {
        return None;
    }
    if request
        .total
        .is_some_and(|total| total as usize != tracks.len())
    {
        return None;
    }
    if let Some(durations) = &request.durations {
        if durations.len() != tracks.len()
            || !tracks.iter().zip(durations).all(|(row, expected)| {
                row.duration_seconds
                    .is_some_and(|listed| (listed - expected).abs() <= RUNTIME_TOLERANCE_SECONDS)
            })
        {
            return None;
        }
    }
    let target = tracks.get(request.position as usize - 1)?;
    if !same_title(&request.title, &target.title)
        || request.versions != versions(target)
        || !row_artist_agrees(&request.performer, row_artist(target))
        || !target
            .duration_seconds
            .is_some_and(|listed| (listed - request.duration).abs() <= RUNTIME_TOLERANCE_SECONDS)
    {
        return None;
    }
    Some(AlbumMapping {
        version: MAPPING_VERSION,
        browse_id: release.release.id.clone(),
        title: release.title.clone(),
        artist: request.artist.clone(),
        tracks: tracks
            .iter()
            .map(|row| MappedTrack {
                position: row.track_number.unwrap_or_default(),
                title: row.title.clone(),
                artist: row_artist(row).to_owned(),
                versions: versions(row),
                duration: row.duration_seconds,
                video_id: row.provenance["albumAudioVideoId"]
                    .as_str()
                    .filter(|id| crate::playback_sources::valid_youtube_video_id(id))
                    .map(str::to_owned),
            })
            .collect(),
    })
}

/// The video id one request maps to inside an already verified mapping. The
/// request is re-validated against the stored album, never trusted by key.
pub fn video_id_in(mapping: &AlbumMapping, request: &AlbumRequest) -> Option<String> {
    if mapping.version != MAPPING_VERSION
        || request
            .total
            .is_some_and(|total| total as usize != mapping.tracks.len())
    {
        return None;
    }
    if let Some(durations) = &request.durations {
        if durations.len() != mapping.tracks.len()
            || !mapping.tracks.iter().zip(durations).all(|(row, expected)| {
                row.duration
                    .is_some_and(|listed| (listed - expected).abs() <= RUNTIME_TOLERANCE_SECONDS)
            })
        {
            return None;
        }
    }
    let row = mapping.tracks.get(request.position as usize - 1)?;
    (row.position == request.position
        && same_title(&request.title, &row.title)
        && request.versions == row.versions
        && row_artist_agrees(&request.performer, &row.artist)
        && row
            .duration
            .is_some_and(|listed| (listed - request.duration).abs() <= RUNTIME_TOLERANCE_SECONDS))
    .then(|| row.video_id.clone())
    .flatten()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cached {
    Mapped(String),
    /// The album is known not to map (or this track has no album audio).
    Unmapped,
    Unknown,
}

pub fn cached(store: &Store, track: &Track) -> Cached {
    let Some(request) = request_for(track) else {
        return Cached::Unmapped;
    };
    if let Some(mapping) = store
        .get_provider_cache(CACHE, &album_key(&request))
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value::<AlbumMapping>(value).ok())
    {
        // A mapping from an older proof format is refreshed, never trusted.
        if mapping.version == MAPPING_VERSION {
            return video_id_in(&mapping, &request).map_or(Cached::Unmapped, Cached::Mapped);
        }
    }
    if store
        .get_provider_cache(CACHE, &negative_key(&request))
        .ok()
        .flatten()
        .is_some()
    {
        return Cached::Unmapped;
    }
    Cached::Unknown
}

/// Map the request's album (network at most once per album), persist the
/// verdict, and return the track's album-audio video id when mapped.
pub async fn ensure_mapped(
    store: &Store,
    source: &dyn AlbumSource,
    track: &Track,
) -> Option<String> {
    match cached(store, track) {
        Cached::Mapped(id) => return Some(id),
        Cached::Unmapped => return None,
        Cached::Unknown => {}
    }
    let request = request_for(track)?;
    let query = format!("{} {}", request.album, request.artist);
    let mut mapping = None;
    if let Ok(releases) = source.search(&query).await {
        for release in releases
            .iter()
            .filter(|release| {
                crate::matching::normalize(&release.title)
                    == crate::matching::normalize(&request.album)
            })
            .take(MAX_CANDIDATE_ALBUMS)
        {
            let Ok(tracks) = source.tracks(release).await else {
                continue;
            };
            if let Some(found) = verify(&request, release, &tracks) {
                mapping = Some(found);
                break;
            }
        }
    } else {
        // Transient failure: record nothing so a later attempt can retry.
        return None;
    }
    match mapping {
        Some(mapping) => {
            let id = video_id_in(&mapping, &request);
            if let Ok(value) = serde_json::to_value(&mapping) {
                let _ = store.set_provider_cache(
                    CACHE,
                    &album_key(&request),
                    &value,
                    MAPPING_TTL_SECONDS,
                );
            }
            id
        }
        None => {
            let _ = store.set_provider_cache(
                CACHE,
                &negative_key(&request),
                &json!({"version": MAPPING_VERSION, "mapped": false}),
                NEGATIVE_TTL_SECONDS,
            );
            None
        }
    }
}

/// The pinned YouTube Music request that plays the mapped album audio while
/// keeping every other fact of the original request.
pub fn counterpart(track: &Track, video_id: &str) -> Track {
    let mut request = track.clone();
    request.id = format!("youtube:{video_id}");
    request.provider = "youtube".into();
    request.provider_id = video_id.to_owned();
    request.source_url = format!("https://www.youtube.com/watch?v={video_id}");
    if !request.provenance.is_object() {
        request.provenance = Value::Object(Default::default());
    }
    request.provenance["catalogProvider"] = json!("youtube-music");
    request.provenance["albumAudioVideoId"] = json!(video_id);
    request.provenance["albumCrosswalk"] = json!(MAPPING_VERSION);
    request
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::artists::{ArtistCredit, ArtistRef};
    use std::sync::Mutex;

    fn id(n: usize) -> String {
        format!("vid{n:08}")
    }

    pub(crate) fn release(title: &str, artist: &str) -> ArtistReleaseRef {
        ArtistReleaseRef {
            release: ArtistRef {
                provider: "youtube-music".into(),
                id: "MPREb_fixture1".into(),
            },
            title: title.into(),
            year: None,
            release_date: None,
            country: None,
            label: None,
            catalog_number: None,
            format: None,
            primary_type: Some("Album".into()),
            secondary_types: vec![],
            track_count: None,
            tracks: vec![],
            artwork_urls: vec![],
            identity_links: vec![],
            source_url: String::new(),
            credits: vec![ArtistCredit {
                name: artist.into(),
                artist: None,
                role: String::new(),
                credited_as: None,
                join_phrase: None,
                source_url: String::new(),
            }],
        }
    }

    pub(crate) fn rows(artist: &str, listing: &[(&str, f64)]) -> Vec<Track> {
        listing
            .iter()
            .enumerate()
            .map(|(index, (title, seconds))| Track {
                id: format!("youtube-music:{}", id(index)),
                provider: "youtube-music".into(),
                artist: artist.into(),
                title: (*title).into(),
                track_number: Some(index as u32 + 1),
                track_total: Some(listing.len() as u32),
                duration_seconds: Some(*seconds),
                provenance: json!({"albumAudioVideoId": id(index)}),
                ..Track::default()
            })
            .collect()
    }

    fn request_track(album: &str, artist: &str, title: &str, position: u32, seconds: f64) -> Track {
        Track {
            id: format!("deezer:{position}"),
            provider: "deezer".into(),
            provider_id: position.to_string(),
            artist: artist.into(),
            title: title.into(),
            album: Some(album.into()),
            track_number: Some(position),
            duration_seconds: Some(seconds),
            provenance: json!({}),
            ..Track::default()
        }
    }

    struct Fake {
        releases: Vec<ArtistReleaseRef>,
        tracks: Vec<Track>,
        searches: Mutex<u32>,
    }
    #[async_trait]
    impl AlbumSource for Fake {
        async fn search(&self, _: &str) -> Result<Vec<ArtistReleaseRef>, String> {
            *self.searches.lock().unwrap() += 1;
            Ok(self.releases.clone())
        }
        async fn tracks(&self, _: &ArtistReleaseRef) -> Result<Vec<Track>, String> {
            Ok(self.tracks.clone())
        }
    }

    fn fake(album: &str, artist: &str, listing: &[(&str, f64)]) -> Fake {
        Fake {
            releases: vec![release(album, artist)],
            tracks: rows(artist, listing),
            searches: Mutex::new(0),
        }
    }

    fn open() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("c.sqlite")).unwrap();
        (directory, store)
    }

    // Marion's Theme (LA Phil) album shape: annotated titles on the request.
    const LA_PHIL: &[(&str, f64)] = &[
        ("Overture", 141.0),
        ("Marion's Theme (Live)", 192.0),
        ("Finale", 233.0),
    ];
    // Victory Lap shape: an album whose request side has no durations list.
    const VICTORY_LAP: &[(&str, f64)] = &[
        ("Victory Lap (Intro)", 76.0),
        ("Dedication", 250.0),
        ("Hussle & Motivate", 183.0),
        ("Blessings", 292.0),
    ];

    #[tokio::test]
    async fn marions_theme_maps_by_position_and_is_reused_without_search() {
        let (_directory, store) = open();
        let source = fake("Marion's Album", "Los Angeles Philharmonic", LA_PHIL);
        let mut track = request_track(
            "Marion's Album",
            "Los Angeles Philharmonic",
            "Marion's Theme (Live)",
            2,
            191.0,
        );
        track.track_total = Some(3);
        track.provenance["albumTrackDurations"] = json!([141.0, 192.0, 233.0]);
        assert_eq!(ensure_mapped(&store, &source, &track).await, Some(id(1)));
        // Another track of the same album maps from the cache: no new search,
        // including a single-track play that knows no track list or total.
        let mut other = request_track(
            "Marion's Album",
            "Los Angeles Philharmonic",
            "Finale",
            3,
            233.5,
        );
        assert_eq!(cached(&store, &other), Cached::Mapped(id(2)));
        other.track_total = None;
        assert_eq!(ensure_mapped(&store, &source, &other).await, Some(id(2)));
        assert_eq!(*source.searches.lock().unwrap(), 1);
        let pinned = counterpart(&other, &id(2));
        assert_eq!(pinned.id, format!("youtube:{}", id(2)));
        assert!(burrata_core::playback_selection::exact_youtube_music_selection(&pinned));
    }

    #[tokio::test]
    async fn hussle_and_motivate_maps_from_title_and_runtime_alone() {
        let (_directory, store) = open();
        let source = fake("Victory Lap", "Nipsey Hussle", VICTORY_LAP);
        let track = request_track(
            "Victory Lap",
            "Nipsey Hussle",
            "Hussle & Motivate",
            3,
            182.0,
        );
        assert_eq!(ensure_mapped(&store, &source, &track).await, Some(id(2)));
    }

    #[tokio::test]
    async fn bonus_track_count_mismatch_never_maps() {
        let (_directory, store) = open();
        let source = fake("Victory Lap", "Nipsey Hussle", VICTORY_LAP);
        let mut track = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        track.track_total = Some(3); // the request edition has no bonus track
        assert_eq!(ensure_mapped(&store, &source, &track).await, None);
        // The refusal is remembered for this request shape; no repeat search.
        assert_eq!(ensure_mapped(&store, &source, &track).await, None);
        assert_eq!(*source.searches.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn runtime_mismatch_never_maps() {
        let (_directory, store) = open();
        let source = fake("Victory Lap", "Nipsey Hussle", VICTORY_LAP);
        let track = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 259.0);
        assert_eq!(ensure_mapped(&store, &source, &track).await, None);
        let mut listed = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        listed.provenance["albumTrackDurations"] = json!([76.0, 250.0, 190.0, 292.0]);
        assert_eq!(ensure_mapped(&store, &source, &listed).await, None);
    }

    #[test]
    fn wrong_album_artist_or_title_does_not_verify() {
        let tracks = rows("Nipsey Hussle", VICTORY_LAP);
        let track = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        let request = request_for(&track).unwrap();
        assert!(verify(&request, &release("Victory Lap", "Nipsey Hussle"), &tracks).is_some());
        assert!(verify(
            &request,
            &release("Victory Lap", "Someone Else"),
            &rows("Someone Else", VICTORY_LAP)
        )
        .is_none());
        assert!(verify(
            &request,
            &release("Victory Lap (Deluxe)", "Nipsey Hussle"),
            &tracks
        )
        .is_none());
        let mut shifted = request_for(&track).unwrap();
        shifted.title = "Blessings".into();
        assert!(verify(&shifted, &release("Victory Lap", "Nipsey Hussle"), &tracks).is_none());
    }

    #[tokio::test]
    async fn track_without_album_audio_is_unmapped() {
        let (_directory, store) = open();
        let mut source = fake("Victory Lap", "Nipsey Hussle", VICTORY_LAP);
        source.tracks[1].provenance = json!({});
        let track = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        assert_eq!(ensure_mapped(&store, &source, &track).await, None);
    }

    #[test]
    fn requests_outside_an_album_or_pinned_by_the_user_are_ignored() {
        let mut track = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        assert!(request_for(&track).is_some());
        track.provenance["userSelectedSource"] = json!(true);
        assert!(request_for(&track).is_none());
        let mut multi = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        multi.disc_number = Some(2);
        assert!(request_for(&multi).is_none());
        let mut bare = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        bare.album = None;
        assert!(request_for(&bare).is_none());
    }

    #[tokio::test]
    async fn another_artists_live_row_never_maps_through_a_credit_elsewhere() {
        // Single-disc compilation: artist A only on track 1; track 2 is a
        // different performer's live take with a close runtime.
        let (_directory, store) = open();
        let mut tracks = rows("Artist A", &[("Opener", 180.0), ("Song (Live)", 201.0)]);
        tracks[1].artist = "Artist B".into();
        let source = Fake {
            releases: vec![release("Hits", "Various")],
            tracks,
            searches: Mutex::new(0),
        };
        let mut track = request_track("Hits", "Artist A", "Song", 2, 200.0);
        track.track_total = Some(2);
        assert_eq!(ensure_mapped(&store, &source, &track).await, None);
    }

    #[tokio::test]
    async fn listed_version_label_absent_from_the_request_never_maps() {
        let (_directory, store) = open();
        let source = fake(
            "Hits",
            "Artist A",
            &[("Opener", 180.0), ("Song (Live)", 201.0)],
        );
        let track = request_track("Hits", "Artist A", "Song", 2, 200.0);
        assert_eq!(ensure_mapped(&store, &source, &track).await, None);
    }

    #[test]
    fn performer_is_independent_of_release_credit() {
        let album = release("Hits", "Queen");
        let mut track = request_track("Hits", "Queen", "Song", 1, 200.);
        track.album_artist = Some("Queen".into());
        let mut listed = rows("Queen", &[("Song", 200.)]);
        let request = request_for(&track).unwrap();
        let mapping = verify(&request, &album, &listed).unwrap();
        track.artist = "Queen Latifah".into();
        let other = request_for(&track).unwrap();
        assert!(verify(&other, &album, &listed).is_none());
        assert!(video_id_in(&mapping, &other).is_none());
        listed[0].artist = track.artist.clone();
        assert!(verify(&request, &album, &listed).is_none());
        assert!(verify(&other, &album, &listed).is_some());
        listed[0].provenance["inheritedArtist"] = json!(true);
        assert!(verify(&other, &album, &listed).is_none());
    }

    #[test]
    fn requested_live_version_requires_live_row() {
        let album = release("Hits", "A");
        let mut track = request_track("Hits", "A", "Song", 1, 200.);
        let listed = rows("A", &[("Song", 200.)]);
        let mapping = verify(&request_for(&track).unwrap(), &album, &listed).unwrap();
        for separate in [false, true] {
            track.title = if separate { "Song" } else { "Song (Live)" }.into();
            track.version = separate.then(|| "Live".into());
            let request = request_for(&track).unwrap();
            assert!(verify(&request, &album, &listed).is_none());
            assert!(video_id_in(&mapping, &request).is_none());
            assert!(verify(&request, &album, &rows("A", &[("Song (Live)", 200.)])).is_some());
        }
    }

    #[tokio::test]
    async fn an_older_stored_mapping_is_refreshed_not_trusted() {
        let (_directory, store) = open();
        let track = request_track("Victory Lap", "Nipsey Hussle", "Dedication", 2, 250.0);
        let request = request_for(&track).unwrap();
        let old = json!({"version": 1, "browseId": "MPREb_x", "title": "Victory Lap",
            "artist": "Nipsey Hussle", "tracks": [{"position": 1, "title": "Dedication",
            "duration": 250.0, "videoId": "vid00000001"}]});
        store
            .set_provider_cache(CACHE, &album_key(&request), &old, 60)
            .unwrap();
        assert_eq!(cached(&store, &track), Cached::Unknown);
        let source = fake("Victory Lap", "Nipsey Hussle", &[("Wrong", 200.)]);
        for _ in 0..2 {
            assert_eq!(ensure_mapped(&store, &source, &track).await, None);
        }
        assert_eq!(*source.searches.lock().unwrap(), 1);
    }
}
