//! Split out of `burrata_providers::compilation_excerpt`: needs the app's real
//! store hooks (excerpt-proof eligibility), which the providers crate lacks.
use crate::storage_open;
use burrata_core::models::Track;
use burrata_providers::compilation_excerpt::*;

#[test]
fn pending_excerpt_publication_is_committed_and_acknowledged_on_retry() {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage_open::open_store(&directory.path().join("library.sqlite")).unwrap();
    let track = Track {
        id: "catalog:pending-excerpt".into(),
        provider: "catalog".into(),
        provider_id: "pending-excerpt".into(),
        title: "Song".into(),
        artist: "Artist".into(),
        album: Some("Fixture Album".into()),
        duration_seconds: Some(180.0),
        ..Track::default()
    };
    store.save_track(&track).unwrap();
    let mut settings = store.settings().unwrap();
    settings.music_directory = directory.path().to_string_lossy().into_owned();
    settings.matching_level = burrata_providers::recording_match::MatchLevel::Flexible;
    settings.background_source_preparation = true;
    settings.streaming_fallback_enabled = true;
    store.save_settings(&settings).unwrap();
    let request = request_fingerprint(&track, settings.matching_level);
    let proof = test_eligible_excerpt_proof(&track);

    let excerpt_root = directory.path().join(".burrata-excerpts");
    std::fs::create_dir_all(&excerpt_root).unwrap();
    let mut excerpt_settings = settings.clone();
    excerpt_settings.music_directory = excerpt_root.to_string_lossy().into_owned();
    let staging = excerpt_root
        .join(".burrata-staging")
        .join(format!("album-excerpt-{}", &request[..16]));
    let staged_file = staging.join("excerpt.m4a");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(&staged_file, b"verified excerpt bytes").unwrap();
    let mut asset_track = track.clone();
    // Simulate a crash after finalization but before the caller restores
    // the catalog duration on the embedded track.
    asset_track.duration_seconds = Some(179.4);
    asset_track.provenance["automaticExcerpt"] = proof["automaticExcerpt"].clone();
    let mut asset = burrata_core::models::LocalAsset {
        id: "asset-pending-excerpt".into(),
        recording_id: track.id.clone(),
        path: String::new(),
        hash: burrata_providers::media::hash_file(&staged_file).unwrap(),
        source_codec: "aac".into(),
        final_codec: "aac".into(),
        source_bitrate: Some(48.0),
        final_bitrate: Some(48.0),
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: None,
        duration_seconds: Some(179.4),
        size_bytes: Some(23),
        bitrate_origin: Some("format".into()),
        processing: "verified excerpt".into(),
        track: asset_track,
    };
    let job_id = format!("album-excerpt-{}", &request[..16]);
    burrata_providers::media::journaled_publish(
        &staged_file,
        &excerpt_settings,
        &job_id,
        "Artist - Song",
        "m4a",
        &mut asset,
        None,
    )
    .unwrap();
    let journal = excerpt_root
        .join(".burrata-staging")
        .join(&job_id)
        .join("publication.json");
    assert!(journal.is_file());

    let (_, mut journaled_asset) =
        burrata_providers::media::recover_publications(&excerpt_settings)
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
    restore_requested_track_duration_for_excerpt_asset(&mut journaled_asset, &track);
    assert_eq!(
        journaled_asset.track.provenance["automaticExcerpt"]["requestFingerprint"],
        request
    );
    assert_eq!(
        request_fingerprint(
            &journaled_asset.track,
            burrata_providers::recording_match::MatchLevel::Flexible
        ),
        request
    );
    assert!(asset_proof_is_eligible(
        &track,
        &journaled_asset.track.provenance,
        burrata_providers::recording_match::MatchLevel::Flexible
    ));

    assert!(recover_pending_excerpt_publication(&store, &track, &settings, &request).unwrap());
    assert!(
        !journal.exists(),
        "committed retry must acknowledge the journal"
    );
    assert!(cached_asset(&store, &track, &settings).is_some());
    assert_eq!(
        std::fs::read(&asset.path).unwrap(),
        b"verified excerpt bytes"
    );
    let recovered_asset = cached_asset(&store, &track, &settings).unwrap();
    assert_eq!(
        recovered_asset.track.duration_seconds,
        track.duration_seconds
    );
    assert_eq!(recovered_asset.duration_seconds, Some(179.4));
}
