//! Logic the desktop UI commands and the matching service tools share: source
//! inspection, search-result enrichment, verified playback links and saving
//! artists and albums to the library. The Tauri commands and the tools in
//! `handlers::ui_gaps` both call these, so the web and Android clients get the
//! desktop behaviour.
use burrata_core::models::{Candidate, Chapter, Track};
use burrata_providers::{
    artist_alias_discovery, artists::ArtistService, playback_sources, youtube_music,
};
use burrata_store::storage::{library::LibraryEntity, Store};
use std::{sync::Arc, time::Duration};

/// Read a YouTube or SoundCloud URL with the configured yt-dlp and describe it as a download candidate.
pub async fn inspect_source(store: &Store, url: &str) -> Result<Candidate, String> {
    let settings = store.settings()?;
    let provider = if url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|h| h == "soundcloud.com" || h.ends_with(".soundcloud.com"))
    {
        "soundcloud"
    } else {
        "youtube"
    };
    burrata_core::source_url::validate_source_url(url, provider)?;
    let source = youtube_music::inspect_url_with_runtime(
        url,
        &settings.yt_dlp_path,
        &settings.js_runtime_path,
    )
    .await?;
    let chapters = source
        .chapters
        .iter()
        .enumerate()
        .filter_map(|(index, c)| {
            let start = c["start_time"].as_f64()?;
            let end = c["end_time"].as_f64()?;
            let title = c["title"].as_str()?.trim();
            if !start.is_finite()
                || !end.is_finite()
                || start < 0.0
                || end <= start
                || title.is_empty()
                || source.duration_seconds.is_some_and(|d| end > d)
            {
                return None;
            }
            Some(Chapter {
                id: format!("chapter-{index}-{}", start.to_bits()),
                title: title.into(),
                start_seconds: start,
                end_seconds: end,
                confidence: "source_metadata_unverified".into(),
                suggested_track: None,
                suggestion_confidence: None,
            })
        })
        .collect::<Vec<_>>();
    let mut inspected = Candidate {
        id: format!("{provider}:{}", source.id),
        provider: provider.into(),
        url: url.to_owned(),
        title: source.title.clone(),
        uploader: source.channel.clone(),
        artwork_url: source.thumbnail_url.clone(),
        chapters: Some(chapters),
        duration_seconds: source.duration_seconds,
        permission: "unknown".into(),
        confidence: "review".into(),
        ..Candidate::default()
    };
    inspected.source_metadata = Some(serde_json::to_value(source).map_err(|e| e.to_string())?);
    Ok(inspected)
}

/// Fill a YouTube or SoundCloud search result from its source page and cache it.
pub async fn enrich_search_result(store: &Store, mut track: Track) -> Result<Track, String> {
    if !matches!(track.provider.as_str(), "youtube" | "soundcloud") {
        return Ok(track);
    }
    let candidate = inspect_source(store, &track.source_url).await?;
    let source = candidate
        .source_metadata
        .as_ref()
        .unwrap_or(&serde_json::Value::Null)
        .clone();
    if !track.provenance.is_object() {
        track.provenance = serde_json::json!({});
    }
    let inferred = matches!(
        track.provenance["artistSource"].as_str(),
        Some("unknown" | "inferred_from_title")
    );
    if (track.artist.is_empty() || inferred)
        && source["artist"].as_str().is_some_and(|s| !s.is_empty())
    {
        track.artist = source["artist"].as_str().unwrap().into();
        track.provenance["artistSource"] = serde_json::json!("source_metadata");
    }
    if let Some(song) = source["song"].as_str().filter(|s| !s.is_empty()) {
        track.title = song.into();
    }
    if track.album.is_none() {
        track.album = source["album"].as_str().map(str::to_owned);
    }
    if track.genre.is_none() {
        track.genre = source["sourceGenres"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .map(str::to_owned);
    }
    track.duration_seconds = candidate.duration_seconds.or(track.duration_seconds);
    track.artwork_url = candidate.artwork_url.clone().or(track.artwork_url);
    track.provenance["sourceMetadata"] = source;
    track.provenance["audioCandidate"] =
        serde_json::to_value(candidate).map_err(|e| e.to_string())?;
    store.cache_track(&track)
}

/// For each requested track (at most 64), the video id of its exact verified
/// playback mapping, or `None` when the track was edited, is local or ambiguous.
pub fn verified_playback_links(
    store: &Store,
    tracks: Vec<Track>,
) -> Result<Vec<Option<String>>, String> {
    let settings = store
        .playback_settings()
        .map_err(|error| error.to_string())?;
    let mut links = Vec::new();
    for requested in tracks.into_iter().take(64) {
        let link = (|| {
            let video = playback_sources::exact_search_mapping(store, &requested, &settings)?;
            let saved = store.get_track(&requested.id).ok()??;
            let level = settings.matching_level;
            let requested_key =
                playback_sources::recognition_request_fingerprint(&requested, level)?;
            if Some(requested_key)
                != playback_sources::recognition_request_fingerprint(&saved, level)
            {
                return None;
            }
            if saved.local_path.is_some() || saved.asset_id.is_some() {
                return None;
            }
            store
                .playback_source_is_unambiguous(&saved.id, &video)
                .unwrap_or(false)
                .then_some(video)
        })();
        links.push(link);
    }
    Ok(links)
}

/// Save an artist to the library, linking a Spotify artist to its MusicBrainz
/// identity first (best effort, eight seconds).
pub async fn save_library_artist(
    store: &Arc<Store>,
    artists: &ArtistService,
    entry: LibraryEntity,
) -> Result<LibraryEntity, String> {
    if entry.provider.as_deref() == Some("spotify") {
        if let Some(id) = entry.provider_id.as_deref() {
            if let Some(mbid) = artist_alias_discovery::cached_spotify_musicbrainz_artist(store, id)
            {
                let _ = store.link_library_entities("artist", "spotify", id, "musicbrainz", &mbid);
            }
            let _ = tokio::time::timeout(
                Duration::from_secs(8),
                artists.resolve_library_spotify_link("artist", id),
            )
            .await;
        }
    }
    let store = store.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = store.try_library_write()?;
        store.save_library_artist(entry)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Save an album and its tracks to the library (Spotify link first, as for artists).
pub async fn save_library_album(
    store: &Arc<Store>,
    artists: &ArtistService,
    entry: LibraryEntity,
    tracks: Vec<Track>,
    expected_count: usize,
) -> Result<LibraryEntity, String> {
    if entry.provider.as_deref() == Some("spotify") {
        if let Some(id) = entry.provider_id.as_deref() {
            let _ = tokio::time::timeout(
                Duration::from_secs(8),
                artists.resolve_library_spotify_link("album", id),
            )
            .await;
        }
    }
    let store = store.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = store.try_library_write()?;
        store.save_library_album(entry, tracks, expected_count)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The chart for a provider page: the stored snapshot when it is under six hours old and `refresh` is
/// false, otherwise a fresh fetch that is stored; a failed fetch falls back to the stored snapshot marked stale.
pub async fn get_chart(
    store: &Store,
    provider_id: &str,
    url: &str,
    refresh: bool,
) -> Result<burrata_core::models::Chart, String> {
    let adapter = burrata_providers::providers::provider(provider_id)?;
    let cached = store.latest_snapshot(provider_id, url)?;
    if !refresh {
        if let Some(c) = &cached {
            if chrono::DateTime::parse_from_rfc3339(&c.fetched_at)
                .is_ok_and(|t| chrono::Utc::now().signed_duration_since(t).num_hours() < 6)
            {
                return store.load_snapshot(&c.id);
            }
        }
    }
    match adapter.get_chart(url).await {
        Ok(chart) => store.save_chart(&chart),
        Err(e) => match cached {
            Some(c) => {
                let mut c = store.load_snapshot(&c.id)?;
                c.stale = true;
                c.warning = Some(format!("Showing cached chart: {e}"));
                Ok(c)
            }
            None => Err(e),
        },
    }
}

/// Whether the SongRec recognizer program can be found for radio and download recognition.
pub fn recognizer_available() -> bool {
    ["songrec", "SongRec"]
        .iter()
        .any(|name| burrata_providers::tools::executable(name, name).is_file())
}

/// The setup facts every client can show: the radio recognition and history settings, the setup flag
/// and whether the recognizer is installed on the device that runs recognition. Host paths and
/// integration details stay with the desktop's own additions.
pub fn release_setup_base(store: &Store) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "minimumProfileReader": store.minimum_profile_reader()?,
        "setupComplete": store.get_json_preference("releaseSetupComplete.v1")?.unwrap_or(serde_json::json!(false)),
        "radioRecognition": store.get_json_preference("radioRecognitionEnabled.v1")?.unwrap_or(serde_json::json!(true)),
        "recognizerAvailable": recognizer_available(),
    }))
}

pub fn set_radio_recognition(store: &Store, enabled: bool) -> Result<(), String> {
    store.set_json_preference("radioRecognitionEnabled.v1", &serde_json::json!(enabled))
}

pub fn complete_release_setup(store: &Store, radio_recognition: bool) -> Result<(), String> {
    set_radio_recognition(store, radio_recognition)?;
    store.set_json_preference("releaseSetupComplete.v1", &serde_json::json!(true))
}
