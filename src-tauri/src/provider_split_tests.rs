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
        &artist,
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
        make_fixture, seed_warm_proof,
    };
    let fixture = make_fixture();
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::storage_open::open_store(&directory.path().join("lexical.sqlite")).unwrap(),
    );
    seed_warm_proof(&store, &fixture);
    let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
    let manager =
        crate::acquisition::AcquisitionManager::new_for_playback_test(store.clone(), connections);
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
