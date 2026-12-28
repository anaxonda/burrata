//! Who may use a source that was only matched by its album.
use super::*;
use crate::album_fallback::{self, tests as album};
use std::sync::atomic::Ordering;

const VIDEO: &str = "abcdefg0000";

#[tokio::test]
async fn only_playback_uses_an_album_match_and_nothing_records_it_as_verified() {
    let (_dir, store) = album::store(vec![album::source("playlist", "abcdefg", &[(0, true)])]);
    let mut settings = store.settings().unwrap();
    settings.preferred_streaming_source = "youtube".into();
    settings.streaming_fallback_enabled = false;
    // The injected extractor is used, whatever is installed.
    settings.yt_dlp_path = "/unused-recovery-fixture".into();
    store.save_settings(&settings).unwrap();
    let track = album::song("deezer:1", "Low Tide", 214.0);
    album::note_refused(&store, &track, 1);
    let deadline = PlaybackDeadline::after(Duration::from_secs(20));
    let fixture = Arc::new(acquisition::RecoveryAcquisitionFixture {
        audio: acquisition::PreviewAudio {
            url: "https://fixture.invalid/album.webm".into(),
            mime_type: "audio/webm".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(215.0),
            source_metadata: Some(json!({"provider": "youtube", "channel": "Somebody"})),
            resolved_title: Some("side a, 1".into()),
            resolved_provider_id: Some(VIDEO.into()),
            chapters: None,
            selected_format_id: None,
            selected_format_has_video: false,
            expected_content_length: None,
            provider_session: None,
            headers: vec![],
        },
        roles: None,
        request: track.clone(),
        deadline: deadline.instant(),
        allow_earlier_deadline: true,
        role_reads: Default::default(),
        extractions: Default::default(),
        validations: Default::default(),
        hold_extraction: false,
        extraction_started: Default::default(),
    });
    let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
    let manager =
        crate::acquisition::AcquisitionManager::new_for_playback_test(store.clone(), connections)
            .with_recovery_fixture_for_test(fixture.clone());
    let (_keep, cancel) = watch::channel(false);
    let trace = SourceTrace::new(None, None, None);
    let resolve = |deadline| {
        Box::pin(resolve_with_album(
            &store,
            &manager,
            &track,
            None,
            cancel.clone(),
            &trace,
            &[],
            deadline,
            2,
            false,
        ))
    };

    // A download, a measurement: the ordinary rules only, with all the time playback has. Their
    // search answers "nothing" from its cache, so only the purpose keeps the album away.
    manager
        .seed_empty_playback_search_for_test(&track, &settings)
        .await;
    assert!(resolve(deadline).await.is_err());
    let download = Purpose::Download.scope(resolve(deadline));
    assert!(download.await.is_err());
    assert_eq!(fixture.extractions.load(Ordering::SeqCst), 0);
    assert!(!deadline.remaining().is_zero());

    let played = Purpose::OwnerListens
        .scope(resolve(deadline))
        .await
        .unwrap();
    let candidate = played.candidate.unwrap();
    assert_eq!(candidate.id, format!("youtube:{VIDEO}"));
    assert!(album_fallback::is_album_match(&candidate));
    assert_eq!(fixture.extractions.load(Ordering::SeqCst), 1);
    assert!(crate::verified_source::replay_candidate(&store, &track).is_none());
    assert!(user_chosen_candidate(&store, &track).is_none());

    // Its address stops working and the video is read again: it plays on, still not verified.
    let recovered = Box::pin(recover_with_trace_context_until(
        &store,
        &manager,
        &track,
        &candidate,
        false,
        cancel.clone(),
        None,
        None,
        None,
        deadline,
        true,
    ))
    .await
    .unwrap();
    let again = recovered.candidate.as_ref().unwrap();
    assert!(album_fallback::is_album_match(again));
    assert!(crate::radio_song::is_playback_only(again));
    assert!(!crate::verified_source::qualifies(&recovered));
}

/// What the daily search verifies plays from the next time on.
#[test]
fn a_source_verified_since_comes_before_the_remembered_one() {
    let (_dir, store) = album::store(vec![album::source("playlist", "abcdefg", &[(0, true)])]);
    let track = album::song("deezer:1", "Low Tide", 214.0);
    album::note_refused(&store, &track, 1);
    let playing = album_source_first(&store, &track).unwrap();
    assert_eq!(playing.id, format!("youtube:{VIDEO}"));
    let better = Candidate {
        id: "youtube:hijklmn0000".into(),
        provider: "youtube".into(),
        url: "https://www.youtube.com/watch?v=hijklmn0000".into(),
        ..Candidate::default()
    };
    crate::verified_source::save(&store, &track, &better, false);
    assert!(album_source_first(&store, &track).is_none());
    // The play that is running stays with its own video.
    assert!(album_fallback::still_used(&store, &track, &playing));
    assert!(album_fallback::is_source_of(&store, &track, &playing));
}
