//! Tests split out of modules that moved to `burrata-providers`: each needs an
//! app-only item (autotag, download verification, media, automation,
//! playback sources, acquisition) and so cannot live in the providers crate.
use crate::models::{Settings, Track};
use burrata_providers::connections::{ConnectionManager, ConnectionSettings, CredentialStore};
use serde_json::json;
use std::{sync::Arc, time::Duration};

#[test]
fn recognition_crosswalk_links_only_the_exact_recording_isrc() {
    use burrata_providers::artist_credit_aliases::test_helpers::{cached_store, release_fixture};
    let code = "BGABC2600001";
    let mut release = release_fixture();
    release["isrcs"] = json!([code]);
    release["media"][0]["tracks"][0]["recording"]["isrcs"] = json!([code]);
    let mut track = crate::artists::parse_musicbrainz_release_tracks(
        &release,
        "4f7f6950-29cc-448d-a25b-445e383612f1",
        "https://musicbrainz.org/release/4f7f6950-29cc-448d-a25b-445e383612f1",
        false,
        None,
    )
    .remove(0);
    track.isrc = None;
    let (_root, store) = cached_store(&release, None);
    let mut recognition = crate::autotag::AudioRecognition {
        provider: "songrec".into(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        isrc: Some(code.into()),
        shazam_id: None,
        excerpt_count: 2,
        agreeing_identifiers: crate::recording_identity::RecognitionIdentifiers {
            isrc: Some(code.into()),
            ..Default::default()
        },
    };
    assert!(matches!(
        crate::download_verification::recognized_identifier_link(&store, &track, &recognition),
        Some(crate::download_verification::IdentifierLink::VerifiedCatalogRecording { .. })
    ));
    recognition.agreeing_identifiers.isrc = None;
    assert_eq!(
        crate::download_verification::recognized_identifier_link(&store, &track, &recognition),
        None
    );
}

#[test]
fn monochrome_classical_compilation_tracks_resolve_direct_candidates() {
    use crate::artists::{parse_monochrome_release, parse_monochrome_release_tracks};
    let release = parse_monochrome_release(&json!({
        "releaseId":"223456789012345679","title":"'Allegro' - Berlin Philharmoniker plays Bach, Beethoven & Mozart",
        "releaseDate":"2025-01-01",
        "artists":[
            {"artistId":"100000000000000001","displayName":"Johann Sebastian Bach"},
            {"artistId":"100000000000000002","displayName":"Ludwig van Beethoven"},
            {"artistId":"100000000000000003","displayName":"Wolfgang Amadeus Mozart"},
            {"artistId":"100000000000000004","displayName":"Berliner Philharmoniker"}
        ],
        "numberOfTracks":80
    }))
    .unwrap();
    let artist = release.credits[3].artist.clone().unwrap();
    let tracks = parse_monochrome_release_tracks(
        &json!({"tracks":[
            {"trackId":"323456789012345679","title":"Brandenburg Concerto No. 3 in G Major, BWV 1048: I. Allegro","duration":352000,"trackNumber":1,
             "artists":[{"artistId":"100000000000000001","displayName":"Johann Sebastian Bach"},{"artistId":"100000000000000004","displayName":"Berliner Philharmoniker"},{"displayName":"Herbert von Karajan"}]},
            {"trackId":"323456789012345680","title":"Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio","duration":447000,"trackNumber":2,
             "artistNames":["Ludwig van Beethoven","Berliner Philharmoniker"],"artistIds":["100000000000000002","100000000000000004"]}
        ]}),
        Some(&artist),
        &release,
    );
    for track in &tracks[..2] {
        let candidate = crate::playback_sources::linked_candidate_for_tests(track).unwrap();
        assert_eq!(candidate.provider, "monochrome");
        assert_eq!(
            candidate.id,
            format!(
                "monochrome:{}",
                track.provenance["providerId"].as_str().unwrap()
            )
        );
    }
}

#[tokio::test]
async fn discogs_navigation_checks_full_edition_before_accepting_recording() {
    use crate::artists::{parse_discogs_release, ArtistCredentials, ArtistService};
    let temp = tempfile::tempdir().unwrap();
    let store =
        Arc::new(crate::storage_open::open_store(&temp.path().join("navigation.sqlite")).unwrap());
    let request = Track {
        title: "La Rumba de Tato".into(),
        artist: "Antoine Tato Garcia".into(),
        album: Some("Rumbason".into()),
        duration_seconds: Some(215.57),
        ..Track::default()
    };
    let credentials = ArtistCredentials {
        discogs_token: Some("fixture-token".into()),
        ..Default::default()
    };
    let service = ArtistService::new(store.clone()).unwrap();
    for (id, duration, matches) in [(29389585, "3:36", true), (25433401, "", false)] {
        store
            .set_provider_cache(
                "artists.release-tracks.discogs-release",
                &id.to_string(),
                &json!({
                    "id": id, "title": "Rumbason",
                    "artists": [{"id": 1312634, "name": "Antoine \"Tato\" Garcia"}],
                    "tracklist": [{"type_": "track", "position": "1",
                        "title": "La Rumba de Tato", "duration": duration}]
                }),
                3600,
            )
            .unwrap();
        let hit = parse_discogs_release(&json!({
            "id": id, "type": "release", "title": "Antoine \"Tato\" Garcia - Rumbason"
        }))
        .unwrap();
        let (_edition, tracks) = service
            .discogs_navigation_edition(hit, &credentials)
            .await
            .unwrap();
        assert_eq!(
            crate::album_navigation::recording_member(&request, &tracks),
            matches
        );
    }
}

struct FailingKeyring;
impl CredentialStore for FailingKeyring {
    fn get(&self, _: &str) -> Result<Option<String>, String> {
        Err("keyring locked".into())
    }
    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        Err("keyring locked".into())
    }
    fn delete(&self, _: &str) -> Result<(), String> {
        Err("keyring locked".into())
    }
}

#[tokio::test]
async fn automation_artist_search_returns_musicbrainz_results_and_keyring_warning() {
    let root = tempfile::tempdir().unwrap();
    let store =
        Arc::new(crate::storage_open::open_store(&root.path().join("library.sqlite")).unwrap());
    store
        .set_provider_cache(
            "artists.search.musicbrainz",
            "fixture artist:1:25",
            &serde_json::json!({"count":1,"artists":[{
                "id":"2ff49515-1701-4bac-a53a-04345893f3f3","name":"Fixture Artist","score":100
            }]}),
            60,
        )
        .unwrap();
    let settings = ConnectionSettings {
        discogs_enabled: true,
        lastfm_enabled: false,
        ..ConnectionSettings::default()
    };
    store
        .set_json_preference("connections", &serde_json::to_value(settings).unwrap())
        .unwrap();
    let artists = crate::artists::ArtistService::new(store.clone()).unwrap();
    let manager = Arc::new(ConnectionManager::with_keyring(
        store,
        Arc::new(FailingKeyring),
    ));
    let result = crate::automation::search_artist_payload(
        &artists,
        manager,
        &serde_json::json!({"query":"Fixture Artist"}),
    )
    .await
    .unwrap();
    assert_eq!(result["results"][0]["name"], "Fixture Artist");
    assert_eq!(
        result["warnings"],
        serde_json::json!(["Discogs credentials unavailable; check Connections settings."])
    );
}

#[tokio::test]
async fn lossless_guard_checks_decoded_file_codec_not_filename_claims() {
    let temp = tempfile::tempdir().unwrap();
    let settings = Settings::default();
    for (name, codec, expected) in [("lossless.flac", "flac", true), ("lossy.m4a", "aac", false)] {
        let path = temp.path().join(name);
        let result = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=stereo",
                "-t",
                "0.1",
                "-c:a",
                codec,
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(
            crate::media::verify_lossless_fallback(&path, &settings)
                .await
                .is_ok(),
            expected
        );
    }
}

#[tokio::test]
async fn cached_lexical_proof_lookup_uses_pre_hydration_path() {
    use burrata_providers::discogs_release_lexical_aliases::tests::{
        make_fixture, seed_warm_playback_proof,
    };
    let fixture = make_fixture();
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::storage_open::open_store(&directory.path().join("lexical.sqlite")).unwrap(),
    );
    seed_warm_playback_proof(&store, &fixture);
    let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
    let manager = crate::acquisition_host::playback_test_manager(store.clone(), connections);
    let trace = crate::playback_sources::SourceTrace::new(None, None, None);
    let (_cancel_sender, cancel) = tokio::sync::watch::channel(false);
    crate::artist_alias_lookup::lookup(
        &manager,
        &fixture.track,
        cancel,
        crate::playback_sources::PlaybackDeadline::after(Duration::from_secs(2)),
        &trace,
    )
    .await
    .unwrap();
    assert!(trace.fresh_exact_alias_track(&fixture.track).is_none());
    assert!(store
        .get_library_track(&fixture.track.id)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn completed_batch_file_is_confined_and_copied_into_staging() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use burrata_providers::slskd::*;
    use serde_json::json;
    use tokio::net::TcpListener;

    let batch_id = "00000000-0000-0000-0000-000000000001";
    let transfer_id = "00000000-0000-0000-0000-000000000002";
    let search_id = "00000000-0000-0000-0000-000000000003";
    let temporary = tempfile::tempdir().unwrap();
    let downloads = temporary.path().join("downloads");
    let staging = temporary.path().join("staging");
    let batch_directory = downloads.join(batch_id).join("House");
    tokio::fs::create_dir_all(&batch_directory).await.unwrap();
    tokio::fs::create_dir_all(&staging).await.unwrap();
    let mut audio_fixture = Vec::new();
    let data_size = 800u32 * 2;
    audio_fixture.extend_from_slice(b"RIFF");
    audio_fixture.extend_from_slice(&(36 + data_size).to_le_bytes());
    audio_fixture.extend_from_slice(b"WAVEfmt ");
    audio_fixture.extend_from_slice(&16u32.to_le_bytes());
    audio_fixture.extend_from_slice(&1u16.to_le_bytes()); // PCM
    audio_fixture.extend_from_slice(&1u16.to_le_bytes()); // mono
    audio_fixture.extend_from_slice(&8_000u32.to_le_bytes());
    audio_fixture.extend_from_slice(&16_000u32.to_le_bytes());
    audio_fixture.extend_from_slice(&2u16.to_le_bytes());
    audio_fixture.extend_from_slice(&16u16.to_le_bytes());
    audio_fixture.extend_from_slice(b"data");
    audio_fixture.extend_from_slice(&data_size.to_le_bytes());
    audio_fixture.resize(audio_fixture.len() + data_size as usize, 0);
    // Data-loss round 3 validates a completed transfer's peer, filename and
    // size against the submission (see slskd::validate_completed), so the
    // mocked completed batch must carry them.
    let completed = json!({"batch":{"transfers":[{
        "id":transfer_id,
        "username":"peer-account",
        "filename":r"House\Night Drive.wav",
        "size":audio_fixture.len() as u64,
        "bytesTransferred":audio_fixture.len() as u64,
        "state":"Succeeded",
        "percentComplete":100
    }]}});
    let submissions = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/api/v0/transfers/downloads/batches",
            post({
                let submissions = submissions.clone();
                let destination = batch_directory.join("Night Drive.wav");
                let audio = audio_fixture.clone();
                move || {
                    submissions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let destination = destination.clone();
                    let audio = audio.clone();
                    async move {
                        // An already completed file skips submission. Model the
                        // first transfer arriving as a result of the POST.
                        tokio::fs::write(destination, audio).await.unwrap();
                        Json(json!({"batch":{"transfers":[{"id":transfer_id}]}}))
                    }
                }
            }),
        )
        .route(
            "/api/v0/transfers/downloads/batches/{id}",
            get({
                let completed = completed.clone();
                move || {
                    let completed = completed.clone();
                    async move { Json(completed) }
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let source = crate::models::CandidateSource::Soulseek {
        username: "peer-account".into(),
        // Windows separators are used by some Soulseek peers; slskd stores
        // the received file in its local batch folder with POSIX separators.
        filename: r"House\Night Drive.wav".into(),
        size_bytes: audio_fixture.len() as u64,
        bitrate_kbps: Some(320),
        search_id: Some(search_id.into()),
        batch_id: Some(batch_id.into()),
        transfer_id: None,
    };
    let client = SlskdClient::new(&format!("http://{address}"), "mock-api-key").unwrap();
    let (_cancel_sender, mut cancel) = tokio::sync::watch::channel(false);
    let progress_transfer = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let observed = progress_transfer.clone();
    let path = wait_for_batch_file(
        &client,
        batch_id,
        "peer-account",
        &source,
        &downloads,
        &staging,
        &mut cancel,
        move |_, transfer_id, _state, _details| {
            if transfer_id.is_some() {
                *observed.lock().unwrap() = transfer_id;
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(tokio::fs::read(&path).await.unwrap(), audio_fixture);
    assert_eq!(
        progress_transfer.lock().unwrap().as_deref(),
        Some(transfer_id)
    );
    assert!(path.starts_with(&staging));

    // Model a restart after submission: the database interrupts the job,
    // but retains the daemon identity so reconciliation never enqueues twice.
    let recovery_db = temporary.path().join("recovery.sqlite");
    let store = crate::storage_open::open_store(&recovery_db).unwrap();
    let mut recovered_source = source.clone();
    let crate::models::CandidateSource::Soulseek {
        transfer_id: stored,
        ..
    } = &mut recovered_source;
    *stored = Some(transfer_id.into());
    let job = crate::models::DownloadJob {
        flexible_matching: Default::default(),
        id: batch_id.into(),
        track: crate::models::Track {
            id: "slskd:recovery-recording".into(),
            provider: "slskd".into(),
            provider_id: "recovery-recording".into(),
            title: "Night Drive".into(),
            ..crate::models::Track::default()
        },
        candidate: crate::models::Candidate {
            provider: "slskd".into(),
            source: Some(recovered_source),
            ..crate::models::Candidate::default()
        },
        state: "downloading".into(),
        progress: 90.0,
        error: None,
        output_path: None,
        created_at: String::new(),
        output_profile: "source".into(),
        disposition: crate::models::ReplacementDisposition::Keep,
        format_id: None,
        chapter_ids: None,
        soulseek: None,
        download_layout: Default::default(),
        playlist_context: None,
    };
    store.save_job(&job).unwrap();
    drop(store);
    let store = crate::storage_open::open_store(&recovery_db).unwrap();
    let recovered = store.get_job(batch_id).unwrap();
    assert_eq!(recovered.state, "interrupted");
    // Staging is a verified copy. Recovery must reuse the committed
    // transfer without consuming or recreating the peer's original.
    let original = batch_directory.join("Night Drive.wav");
    assert_eq!(tokio::fs::read(&original).await.unwrap(), audio_fixture);
    let recovered_path = wait_for_batch_file(
        &client,
        batch_id,
        "peer-account",
        recovered.candidate.source.as_ref().unwrap(),
        &downloads,
        &staging,
        &mut cancel,
        |_, _, _, _| {},
    )
    .await
    .unwrap();
    assert_eq!(recovered_path, path);
    assert_eq!(
        tokio::fs::read(&recovered_path).await.unwrap(),
        audio_fixture
    );
    assert_eq!(tokio::fs::read(&original).await.unwrap(), audio_fixture);
    assert_eq!(submissions.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Exercise the real publication and persistence path after the peer
    // handoff. The fixture has a known BPM/key, so this checks tag writing
    // without depending on analysis of a very short silent WAV.
    let music = temporary.path().join("music");
    tokio::fs::create_dir_all(&music).await.unwrap();
    let settings = crate::models::Settings {
        music_directory: music.to_string_lossy().into_owned(),
        ..crate::models::Settings::default()
    };
    let mut track = crate::models::Track {
        id: "slskd:test-recording".into(),
        provider: "slskd".into(),
        provider_id: "test-recording".into(),
        artist: "Artist Name".into(),
        title: "Night Drive".into(),
        duration_seconds: Some(0.1),
        bpm: Some(120.0),
        key: Some("8A".into()),
        ..crate::models::Track::default()
    };
    track.provenance = json!({"acquisition":{"provider":"slskd","id":"slskd:test-candidate","source":source.clone()}});
    let candidate = crate::models::Candidate {
        source_metadata: None,
        id: "slskd:test-candidate".into(),
        provider: "slskd".into(),
        url: String::new(),
        title: "Artist Name - Night Drive".into(),
        uploader: Some("peer-account".into()),
        duration_seconds: None,
        artwork_url: None,
        chapters: None,
        formats: vec![],
        permission: "unknown".into(),
        confidence: "review".into(),
        score: 0.8,
        reasons: vec![],
        soulseek_grant: None,
        search_hints: None,
        official: false,
        source: Some(source),
    };
    let store_path = temporary.path().join("burrata.sqlite");
    let store = crate::storage_open::open_store(&store_path).unwrap();
    store.save_track(&track).unwrap();
    let asset = crate::media::finalize_download(
        &path,
        &track,
        &candidate,
        &settings,
        "source",
        "slskd-test-job",
        &crate::key_analyzer::native(),
    )
    .await
    .unwrap();
    crate::media::acknowledge_publication(&settings, "slskd-test-job").unwrap();
    store.save_asset(&asset).unwrap();

    let hydrated = store.get_track(&track.id).unwrap().unwrap();
    assert_eq!(hydrated.local_availability, "available");
    assert_eq!(hydrated.local_path.as_deref(), Some(asset.path.as_str()));
    assert_eq!(hydrated.asset_id.as_deref(), Some(asset.id.as_str()));
    use lofty::file::TaggedFileExt;
    let tagged = lofty::probe::Probe::open(&asset.path)
        .unwrap()
        .guess_file_type()
        .unwrap()
        .read()
        .unwrap();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap();
    use lofty::tag::Accessor;
    assert_eq!(tag.artist().as_deref(), Some("Artist Name"));
    assert_eq!(tag.title().as_deref(), Some("Night Drive"));
    let inspected = crate::media::inspect_local_file(std::path::Path::new(&asset.path), &settings)
        .await
        .unwrap();
    assert_eq!(inspected.bpm, Some(120.0));
    assert_eq!(inspected.key.as_deref(), Some("8A"));
    // Tagging the published file must leave the recovery copy untouched.
    assert_eq!(tokio::fs::read(&original).await.unwrap(), audio_fixture);
    server.abort();
}
