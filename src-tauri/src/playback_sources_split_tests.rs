//! Split out of `burrata_providers::playback_sources`: needs the app's real
//! `PlaybackSourcesHost` (reviewed portable-source resolution lives in
//! `playlist_sync`).
use burrata_core::models::{Candidate, LocalAsset, Track};
use burrata_providers::playback_sources::{resolve, selected_preview_track};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::watch;

fn stored_asset(id: &str, track: &Track, path: &std::path::Path) -> LocalAsset {
    LocalAsset {
        id: id.into(),
        recording_id: track.id.clone(),
        path: path.to_string_lossy().into_owned(),
        hash: format!("hash-{id}"),
        source_codec: "flac".into(),
        final_codec: "flac".into(),
        source_bitrate: None,
        final_bitrate: None,
        sample_rate: Some(48_000),
        channels: Some(2),
        bit_depth: Some(24),
        duration_seconds: Some(210.0),
        size_bytes: Some(1024),
        bitrate_origin: Some("stream".into()),
        processing: "managed copy".into(),
        track: track.clone(),
    }
}

#[tokio::test]
async fn downloaded_portable_source_uses_local_asset_before_reviewed_online_binding() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::storage_open::open_store(&directory.path().join("portable-local.sqlite")).unwrap(),
    );
    let mut settings = store.settings().unwrap();
    settings.preferred_streaming_source = "youtube".into();
    settings.streaming_fallback_enabled = false;
    store.save_settings(&settings).unwrap();
    let connections = Arc::new(burrata_providers::connections::ConnectionManager::new(
        store.clone(),
    ));
    let acquisition = crate::acquisition_host::playback_test_manager(store.clone(), connections);
    let path = directory.path().join("download.flac");
    std::fs::write(&path, b"registered local audio").unwrap();
    let track = Track {
        id: "spotify:portable-local".into(),
        provider: "spotify".into(),
        provider_id: "portable-local".into(),
        source_url: "https://open.spotify.com/track/portable-local".into(),
        artist: "Artist".into(),
        title: "Downloaded recording".into(),
        local_path: Some(path.to_string_lossy().into_owned()),
        provenance: json!({"portablePlaybackSource": {
            "provider": "monochrome", "sourceId": "reviewed", "matchingLevel": "exact", "sourceHash": "a".repeat(64),
        }}),
        ..Track::default()
    };
    store.save_track(&track).unwrap();
    store
        .save_asset(&stored_asset("portable-local", &track, &path))
        .unwrap();
    let (_sender, cancel) = watch::channel(false);
    let local = resolve(&store, &acquisition, &track, None, cancel.clone())
        .await
        .unwrap();
    assert_eq!(local.source.input, path.to_string_lossy());
    assert!(local.candidate.is_none());
    let selected = Candidate {
        provider: "youtube".into(),
        id: "youtube:audition".into(),
        url: "not a source URL".into(),
        title: "Selected audition".into(),
        ..Candidate::default()
    };
    let saved_before_audition = store.get_track(&track.id).unwrap().unwrap();
    let request = selected_preview_track(&track, &selected);
    assert_eq!(request.id, track.id);
    assert_eq!(request.title, track.title);
    assert_eq!(request.provenance, track.provenance);
    assert!(request.local_path.is_none());
    let audition = resolve(
        &store,
        &acquisition,
        &request,
        Some(selected),
        cancel.clone(),
    )
    .await;
    assert!(
        audition.is_err(),
        "An unavailable selected audition must not play the registered download"
    );
    let saved = store.get_track(&track.id).unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(saved).unwrap(),
        serde_json::to_value(saved_before_audition).unwrap()
    );
    // The reviewed provider is disabled. Local playback must still succeed,
    // but losing that file must not authorize a different online recording.
    std::fs::remove_file(&path).unwrap();
    let failure = resolve(&store, &acquisition, &track, None, cancel)
        .await
        .err()
        .unwrap();
    assert_eq!(
        failure,
        "The reviewed portable playback provider is no longer configured"
    );
}
