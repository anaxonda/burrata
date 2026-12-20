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
    let mut saved = store.cache_track(&track)?;
    // Still no artist: read it from the caption on channel evidence only (the
    // catalog lookup runs for queued rows). Display overlay; never saved.
    if burrata_providers::youtube_display_resolver::wants_display_artist(&saved) {
        let target = burrata_providers::youtube_display_resolver::target_of(&saved);
        let parse =
            burrata_core::youtube_display_artist::parse_display(&target.title, &target.channel);
        if let Some(decision) = burrata_core::youtube_display_artist::decide(&parse, &[]) {
            burrata_providers::youtube_display_resolver::apply_resolution(
                &mut saved,
                &burrata_providers::youtube_display_resolver::Resolution {
                    artist: decision.artist,
                    title: decision.title,
                    album: None,
                    artwork_url: None,
                    basis: "channel",
                },
            );
        }
    }
    Ok(saved)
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

/// Replace each folder path of a local-album page with its last name.
pub fn reduce_folders(value: &mut serde_json::Value) {
    if let Some(folders) = value.get_mut("folders").and_then(|f| f.as_array_mut()) {
        for folder in folders {
            if let Some(text) = folder.as_str() {
                let name = text
                    .trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                *folder = serde_json::Value::String(name);
            }
        }
    }
}

/// Matching candidates for a local album. `host_paths` keeps the full folder paths (the desktop shows
/// them); without it each folder is reduced to its last name, so a web client never sees host paths.
pub fn local_album_matches(
    store: &Store,
    local_album_id: &str,
    query: &str,
    host_paths: bool,
) -> Result<serde_json::Value, String> {
    let page = store.local_album_matches(local_album_id, query)?;
    let mut value = serde_json::to_value(page).map_err(|e| e.to_string())?;
    if !host_paths {
        reduce_folders(&mut value);
    }
    Ok(value)
}

/// Check that a chapter row is one of the inspected source's chapters, re-inspect the source and save the
/// parent and chapter rows.
pub async fn register_chapter_track(store: &Store, track: Track) -> Result<Track, String> {
    let range = track
        .playback_range
        .clone()
        .ok_or("Chapter playback range is missing")?;
    if !range.start_time.is_finite()
        || !range.end_time.is_finite()
        || range.start_time < 0.0
        || range.end_time <= range.start_time
        || range
            .parent_duration_seconds
            .is_some_and(|d| !d.is_finite() || d < range.end_time)
        || track.id != format!("chapter:{}:{}", range.parent_track_id, range.chapter_id)
        || track.provider != "chapter"
    {
        return Err("Invalid chapter identity or range".into());
    }
    let candidate: Candidate = serde_json::from_value(track.provenance["audioCandidate"].clone())
        .map_err(|_| "Chapter source is missing")?;
    burrata_core::source_url::validate_source_url(&range.source_url, &candidate.provider)?;
    let matches_range = |chapters: &Option<Vec<Chapter>>| {
        chapters.as_ref().is_some_and(|chapters| {
            chapters.iter().any(|c| {
                c.id == range.chapter_id
                    && c.start_seconds == range.start_time
                    && c.end_seconds == range.end_time
            })
        })
    };
    if candidate.url != range.source_url || !matches_range(&candidate.chapters) {
        return Err("Chapter boundaries do not match the inspected source".into());
    }
    let parent: Track = serde_json::from_value(track.provenance["parentTrack"].clone())
        .map_err(|_| "Chapter parent track is missing")?;
    if parent.id != range.parent_track_id {
        return Err("Chapter parent identity does not match".into());
    }
    let refreshed = inspect_source(store, &range.source_url).await?;
    if !matches_range(&refreshed.chapters) {
        return Err(
            "Chapter boundaries changed. Refresh this source before playing the chapter.".into(),
        );
    }
    let mut track = track;
    track.provenance["audioCandidate"] =
        serde_json::to_value(refreshed).map_err(|e| e.to_string())?;
    store.cache_track(&parent)?;
    store.cache_track(&track)
}

/// `discover_pairing_host`: search the local network for the Burrata that is
/// showing the typed eight-digit pairing number (see
/// `burrata_remote::discover` and `docs/specs/pairing-discovery.md`). The
/// answer is the address and the certificate fingerprint to pin; the caller
/// then pairs with the number over that pinned connection. The desktop's Tauri
/// command, the web/Android transports and the device-sync pairing share this.
pub async fn discover_pairing_host(
    code: &str,
    hosts: &[String],
) -> Result<serde_json::Value, String> {
    // Besides the local network, tailnet peers, servers seen before and these known hosts are asked.
    let hosts = hosts
        .iter()
        .filter_map(|h| h.trim().trim_matches(['[', ']']).parse().ok())
        .collect();
    let found = burrata_remote::discover::find_with_hosts(code.to_owned(), hosts).await?;
    Ok(serde_json::json!({
        "addresses": [found.address],
        "fingerprint": found.fingerprint.to_string(),
    }))
}

#[cfg(test)]
mod chapter_tests {
    use super::*;

    #[test]
    fn local_album_folders_show_only_their_last_name_off_the_desktop() {
        let mut page = serde_json::json!({"folders": ["/home/me/Music/Album One/", "C:\\Music\\Two"], "state": "x"});
        reduce_folders(&mut page);
        assert_eq!(page["folders"], serde_json::json!(["Album One", "Two"]));
        assert_eq!(page["state"], "x");
    }

    use burrata_core::models::PlaybackRange;

    fn store() -> Store {
        let dir = std::env::temp_dir().join(format!("burrata-chapter-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Store::open(
            &dir.join("library.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap()
    }

    fn chapter() -> Track {
        Track {
            id: "chapter:youtube:abc:c1".into(),
            provider: "chapter".into(),
            playback_range: Some(PlaybackRange {
                parent_track_id: "youtube:abc".into(),
                chapter_id: "c1".into(),
                start_time: 10.0,
                end_time: 70.0,
                source_url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
                parent_title: "Parent".into(),
                parent_duration_seconds: None,
            }),
            ..Track::default()
        }
    }

    #[tokio::test]
    async fn chapter_rows_with_a_bad_identity_or_range_are_refused() {
        let store = store();
        let mut missing = chapter();
        missing.playback_range = None;
        assert!(register_chapter_track(&store, missing).await.is_err());
        let mut backwards = chapter();
        backwards.playback_range.as_mut().unwrap().end_time = 5.0;
        assert_eq!(
            register_chapter_track(&store, backwards).await.unwrap_err(),
            "Invalid chapter identity or range"
        );
        let mut renamed = chapter();
        renamed.id = "chapter:youtube:abc:other".into();
        assert_eq!(
            register_chapter_track(&store, renamed).await.unwrap_err(),
            "Invalid chapter identity or range"
        );
        assert_eq!(
            register_chapter_track(&store, chapter()).await.unwrap_err(),
            "Chapter source is missing"
        );
    }
}
