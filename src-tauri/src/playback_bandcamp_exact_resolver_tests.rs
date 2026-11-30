// Add as a #[cfg(test)] path module of playback_sources.rs.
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
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store =
            Arc::new(Store::open(&directory.path().join("bandcamp-exact-route.sqlite")).unwrap());
        store.save_settings(&settings).unwrap();
        let deadline = PlaybackDeadline::after(Duration::from_secs(5));
        let io = Arc::new(acquisition::RecoveryAcquisitionFixture {
            audio,
            roles: None,
            request: track.clone(),
            deadline: deadline.instant(),
            role_reads: Default::default(),
            extractions: Default::default(),
            validations: Default::default(),
            hold_extraction,
            extraction_started: Default::default(),
        });
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let manager = AcquisitionManager::new_for_playback_test(store.clone(), connections)
            .with_recovery_fixture_for_test(io.clone());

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

    async fn resolve(&self, cancel: watch::Receiver<bool>) -> Result<ResolvedSource, String> {
        within_shared_deadline(
            self.deadline,
            Box::pin(resolve_inner(
                &self.store,
                &self.manager,
                &self.track,
                None,
                cancel,
                &self.trace,
                &[],
                self.deadline,
                2,
                false,
            )),
        )
        .await
    }
}

#[tokio::test]
async fn bandcamp_album_lookup_row_plays_exact_source_with_fallback_disabled() {
    assert!(
        crate::bandcamp::playback_enabled(),
        "fixture requires stock Bandcamp policy"
    );
    let fixture = Fixture::new(
        typed_album_track(),
        bandcamp_only_settings(),
        fresh_bandcamp_audio(),
        false,
    );
    let (_cancel, receiver) = watch::channel(false);
    let result = fixture.resolve(receiver).await;
    assert_eq!(
        fixture.io.extractions.load(Ordering::SeqCst),
        1,
        "a typed album row must dispatch its exact page (terminal error: {:?})",
        result.as_ref().err(),
    );
    assert_eq!(fixture.io.validations.load(Ordering::SeqCst), 1);
    let source = result.unwrap_or_else(|error| panic!("exact source did not resolve: {error}"));
    let candidate = source.candidate.expect("typed exact candidate");
    assert_eq!(candidate.provider, "bandcamp");
    assert_eq!(candidate.id, fixture.track.id);
    assert_eq!(candidate.url, PAGE);
    assert!(fixture.events.lock().unwrap().iter().any(|event| {
        event["phase"] == "full_identity_check" && event["details"]["ok"] == true
    }));
}
