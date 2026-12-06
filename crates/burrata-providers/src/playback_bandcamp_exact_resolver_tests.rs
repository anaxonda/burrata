use super::*;
use std::sync::{atomic::Ordering, Arc, Mutex};

const PAGE: &str = "https://lucassanttana.bandcamp.com/track/night-time-in-the-backyard";
const ALBUM_PAGE: &str = "https://lucassanttana.bandcamp.com/album/record";
const TRACK_ID: &str = "2065435071";

fn typed_album_track() -> Track {
    Track {
        id: format!("bandcamp:{TRACK_ID}"),
        provider: "bandcamp".into(),
        provider_id: TRACK_ID.into(),
        source_url: PAGE.into(),
        artist: "Lucas Santtana".into(),
        title: "Night-time in the backyard".into(),
        album: Some("Record".into()),
        duration_seconds: Some(197.75),
        track_number: Some(1),
        provenance: json!({
            "sourceKind": "album",
            "browserImport": false,
            "captureProvider": "bandcamp",
            "playbackMode": "lookup",
            "bandcampArtistRelease": {
                "bandId": "123",
                "kind": "album",
                "releaseId": "456",
                "releaseUrl": ALBUM_PAGE,
                "trackId": TRACK_ID
            }
        }),
        ..Track::default()
    }
}

fn fresh_bandcamp_audio() -> acquisition::PreviewAudio {
    acquisition::PreviewAudio {
        url: format!(
            "https://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/{TRACK_ID}?token=fixture"
        ),
        mime_type: "audio/mpeg".into(),
        codec: Some("mp3".into()),
        bitrate_kbps: Some(128.0),
        duration_seconds: Some(197.76),
        source_metadata: Some(json!({
            "provider": "bandcamp",
            "track": "Night-time in the backyard",
            "artist": "Lucas Santtana",
            "bandId": 123,
            "albumId": 456,
            "albumUrl": ALBUM_PAGE
        })),
        resolved_title: Some("Lucas Santtana - Night-time in the backyard".into()),
        resolved_provider_id: Some(TRACK_ID.into()),
        chapters: Some(vec![]),
        selected_format_id: Some("mp3-128".into()),
        selected_format_has_video: false,
        expected_content_length: Some(1_000_000),
        provider_session: None,
        headers: vec![],
    }
}

fn bandcamp_only_settings() -> Settings {
    Settings {
        preferred_streaming_source: "bandcamp".into(),
        streaming_fallback_enabled: false,
        streaming_fallback_sources: vec![],
        bandcamp_fallback_enabled: false,
        ..Settings::default()
    }
}

struct Fixture {
    _directory: tempfile::TempDir,
    store: Arc<Store>,
    manager: AcquisitionManager,
    track: Track,
    io: Arc<acquisition::RecoveryAcquisitionFixture>,
    trace: SourceTrace,
    events: Arc<Mutex<Vec<Value>>>,
    deadline: PlaybackDeadline,
}

impl Fixture {
    fn new(
        track: Track,
        settings: Settings,
        audio: acquisition::PreviewAudio,
        hold_extraction: bool,
        playback_enabled: bool,
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("bandcamp-exact-route.sqlite"))
                .unwrap(),
        );
        store.save_settings(&settings).unwrap();
        let deadline = PlaybackDeadline::after(Duration::from_secs(5));
        let io = Arc::new(acquisition::RecoveryAcquisitionFixture {
            audio,
            roles: None,
            request: track.clone(),
            deadline: deadline.instant(),
            allow_earlier_deadline: false,
            role_reads: Default::default(),
            extractions: Default::default(),
            validations: Default::default(),
            hold_extraction,
            extraction_started: Default::default(),
        });
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let manager = crate::acquisition::AcquisitionManager::new_for_playback_test(
            store.clone(),
            connections,
        )
        .with_recovery_fixture_for_test(io.clone())
        .with_bandcamp_playback_for_test(playback_enabled);

        let events = Arc::new(Mutex::new(vec![]));
        let captured = events.clone();
        let trace = SourceTrace::new(None, None, None)
            .with_test_sink(Arc::new(move |event| captured.lock().unwrap().push(event)));
        Self {
            _directory: directory,
            store,
            manager,
            track,
            io,
            trace,
            events,
            deadline,
        }
    }

    async fn resolve(
        &self,
        selected: Option<Candidate>,
        failed: &[FailedPlaybackCandidate],
        cancel: watch::Receiver<bool>,
    ) -> Result<ResolvedSource, String> {
        within_shared_deadline(
            self.deadline,
            Box::pin(resolve_inner(
                &self.store,
                &self.manager,
                &self.track,
                selected,
                cancel,
                &self.trace,
                failed,
                self.deadline,
                2,
                false,
            )),
        )
        .await
    }

    fn dispatched_providers(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event["phase"] == "provider_start")
            .map(|event| event["provider"].as_str().unwrap().to_owned())
            .collect()
    }
}

async fn verify_exact_source(settings: Settings, selected: Option<Candidate>) {
    let fixture = Fixture::new(
        typed_album_track(),
        settings,
        fresh_bandcamp_audio(),
        false,
        true,
    );
    let (_cancel, receiver) = watch::channel(false);
    let result = fixture.resolve(selected, &[], receiver).await;
    assert_eq!(
        fixture.io.extractions.load(Ordering::SeqCst),
        1,
        "a typed album row must dispatch its exact page (terminal error: {:?})",
        result.as_ref().err(),
    );
    assert_eq!(fixture.io.validations.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.dispatched_providers(), ["bandcamp"]);
    let source = result.unwrap_or_else(|error| panic!("exact source did not resolve: {error}"));
    let candidate = source.candidate.expect("typed exact candidate");
    assert_eq!(candidate.provider, "bandcamp");
    assert_eq!(candidate.id, fixture.track.id);
    assert_eq!(candidate.url, PAGE);
    assert!(fixture.events.lock().unwrap().iter().any(|event| {
        event["phase"] == "full_identity_check"
            && event["provider"] == "bandcamp"
            && event["details"]["ok"] == true
            && event["details"]["proofKind"] == "verified_extractor"
    }));
}

#[tokio::test]
async fn bandcamp_album_lookup_row_plays_exact_source_with_fallback_disabled() {
    verify_exact_source(bandcamp_only_settings(), None).await;
    verify_exact_source(
        Settings {
            preferred_streaming_source: "youtube".into(),
            ..bandcamp_only_settings()
        },
        None,
    )
    .await;
}

fn fallback_settings(preferred: &str, fallback: &str) -> Settings {
    Settings {
        preferred_streaming_source: preferred.into(),
        streaming_fallback_enabled: true,
        streaming_fallback_sources: vec![fallback.into()],
        bandcamp_fallback_enabled: true,
        ..Settings::default()
    }
}

#[tokio::test]
async fn exact_bandcamp_dispatch_does_not_race_another_provider() {
    for (preferred, fallback) in [("bandcamp", "youtube"), ("youtube", "bandcamp")] {
        let settings = fallback_settings(preferred, fallback);
        verify_exact_source(settings.clone(), None).await;
        let fixture = Fixture::new(
            typed_album_track(),
            settings,
            fresh_bandcamp_audio(),
            true,
            true,
        );
        let (_cancel, receiver) = watch::channel(false);
        let mut resolution = Box::pin(fixture.resolve(None, &[], receiver));
        tokio::select! {
            _ = &mut resolution => panic!("exact request finished before the held extraction"),
            ready = tokio::time::timeout(Duration::from_secs(2), fixture.io.extraction_started.notified()) => ready.expect("fresh extraction entered"),
        }
        // Poll the whole resolver while extraction is pending so a parallel
        // provider dispatch cannot hide behind a fast successful first attempt.
        tokio::select! {
            _ = &mut resolution => panic!("held extraction unexpectedly finished"),
            _ = tokio::time::sleep(Duration::from_millis(30)) => {}
        }
        assert_eq!(fixture.dispatched_providers(), ["bandcamp"]);
        assert_eq!(fixture.io.extractions.load(Ordering::SeqCst), 1);
        drop(resolution);
        assert_eq!(fixture.io.validations.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn unverified_fresh_bandcamp_identity_never_falls_back() {
    for change in ["track", "release", "band", "duration"] {
        let mut audio = fresh_bandcamp_audio();
        match change {
            "track" => audio.resolved_provider_id = Some("999".into()),
            "release" => audio.source_metadata.as_mut().unwrap()["albumId"] = json!(999),
            "band" => audio.source_metadata.as_mut().unwrap()["bandId"] = json!(999),
            _ => audio.duration_seconds = Some(210.0),
        }
        let fixture = Fixture::new(
            typed_album_track(),
            fallback_settings("youtube", "bandcamp"),
            audio,
            false,
            true,
        );
        let (_cancel, receiver) = watch::channel(false);
        let result = fixture.resolve(None, &[], receiver).await;
        assert_eq!(
            crate::playback_failure::classify(&result.err().expect("conflicting fresh proof"))
                .category,
            crate::playback_failure::FailureCategory::RecordingIdentityMismatch,
            "{change}"
        );
        assert_eq!(fixture.dispatched_providers(), ["bandcamp"]);
        assert_eq!(fixture.io.extractions.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.io.validations.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn disabled_or_excluded_bandcamp_source_stops_before_extraction() {
    for enabled in [false, true] {
        let fixture = Fixture::new(
            typed_album_track(),
            fallback_settings("youtube", "bandcamp"),
            fresh_bandcamp_audio(),
            false,
            enabled,
        );
        let failures = [FailedPlaybackCandidate {
            provider: "bandcamp".into(),
            id: fixture.track.id.clone(),
        }];
        let (_cancel, receiver) = watch::channel(false);
        let (failed, reason): (&[_], _) = if enabled {
            (&failures, "Exact Bandcamp source is unavailable")
        } else {
            (&[], "Bandcamp playback is disabled")
        };
        assert_eq!(
            fixture
                .resolve(None, failed, receiver)
                .await
                .err()
                .as_deref(),
            Some(reason)
        );
        assert!(fixture.dispatched_providers().is_empty());
        assert_eq!(fixture.io.extractions.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.io.validations.load(Ordering::SeqCst), 0);
        if !enabled {
            assert!(fixture.events.lock().unwrap().iter().any(|event| {
                event["phase"] == "provider_skipped"
                    && event["provider"] == "bandcamp"
                    && event["details"]["reason"] == "bandcamp_playback_disabled"
            }));
        }
    }
}

#[tokio::test]
async fn malformed_and_manually_overridden_bandcamp_rows_stay_unpinned() {
    for change in [
        "track",
        "missing_album",
        "other_store",
        "album_url",
        "manual_url",
        "manual_lookup",
        "unmarked",
    ] {
        let mut track = typed_album_track();
        match change {
            "track" => track.provenance["bandcampArtistRelease"]["trackId"] = json!("999"),
            "missing_album" => {
                track.provenance["bandcampArtistRelease"]
                    .as_object_mut()
                    .unwrap()
                    .remove("releaseUrl");
            }
            "other_store" => {
                track.provenance["bandcampArtistRelease"]["releaseUrl"] =
                    json!("https://other.bandcamp.com/album/record")
            }
            "album_url" => track.source_url = ALBUM_PAGE.into(),
            "manual_url" => track.provenance["manualFields"] = json!({"sourceUrl":true}),
            "manual_lookup" => track.provenance["manualFields"] = json!({"playbackMode":true}),
            _ => {
                track
                    .provenance
                    .as_object_mut()
                    .unwrap()
                    .remove("bandcampArtistRelease");
            }
        }
        let settings = bandcamp_only_settings();
        assert!(!exact_bandcamp_artist_release_selection(&track), "{change}");
        assert!(overrides_import_url(&track, &settings), "{change}");
        let fixture = Fixture::new(track, settings, fresh_bandcamp_audio(), false, true);
        let (_cancel, receiver) = watch::channel(false);
        assert_eq!(
            fixture.resolve(None, &[], receiver).await.err().as_deref(),
            Some(SOURCE_NO_RESULTS),
            "{change}"
        );
        assert_eq!(fixture.io.extractions.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn explicit_candidate_keeps_its_existing_exact_bandcamp_route() {
    let track = typed_album_track();
    let mut candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
    candidate.id = track.id.clone();
    verify_exact_source(bandcamp_only_settings(), Some(candidate)).await;
}

#[test]
fn browser_album_import_keeps_its_legacy_linked_identity() {
    use sha2::Digest;

    let mut track = typed_album_track();
    track.provider_id = format!("{:x}", sha2::Sha256::digest(PAGE.as_bytes()));
    track.id = format!("bandcamp:{}", track.provider_id);
    track
        .provenance
        .as_object_mut()
        .unwrap()
        .remove("bandcampArtistRelease");
    track.provenance["browserImport"] = json!(true);

    assert!(crate::bandcamp::is_original_browser_track_link(&track));
    assert!(!exact_bandcamp_artist_release_selection(&track));
    let candidate = linked_candidate_with_bandcamp(&track, true).unwrap();
    assert_eq!(candidate.provider, "bandcamp");
    assert_eq!(candidate.url, PAGE);
    assert!(candidate.id.is_empty());
}
