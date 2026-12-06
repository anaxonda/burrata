//! Explicit-network live diagnostics split out of
//! `burrata_providers::playback_sources`: each decodes resolved audio with the
//! native output's PCM collector, which the providers crate cannot see.
use burrata_core::models::{Settings, Track};
use burrata_providers::{
    acquisition::AcquisitionManager, playback_sources::*, playback_util::PlaybackDeadline,
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

mod direct_youtube_live {
    use super::*;

    #[tokio::test]
    #[ignore = "explicit public-network opt-in; production resolver plus finite decoder PCM, no device/catalog proof"]
    async fn live_direct_youtube_foreground_matthew_production_resolver_pcm() {
        run_live_direct_foreground(Track {
            id: "youtube:uZGRATckoBM".into(),
            provider: "youtube".into(),
            provider_id: "uZGRATckoBM".into(),
            source_url: "https://www.youtube.com/watch?v=uZGRATckoBM".into(),
            title: "Matthew".into(),
            duration_seconds: Some(228.),
            ..Track::default()
        })
        .await;
    }

    #[tokio::test]
    #[ignore = "explicit public-network and source-fixture opt-in; no device/catalog proof"]
    async fn live_direct_youtube_foreground_source_fixture_pcm() {
        let fixture: serde_json::Value = serde_json::from_str(
            &std::env::var("BURRATA_DIRECT_YOUTUBE_SOURCE_FIXTURE")
                .expect("requires an explicit public source fixture"),
        )
        .expect("source fixture must be JSON");
        let id = fixture["videoId"].as_str().expect("videoId required");
        assert!(valid_youtube_video_id(id));
        let title = fixture["title"].as_str().expect("source title required");
        assert!(valid_anchor_title(title));
        let duration = fixture["durationSeconds"]
            .as_f64()
            .expect("source duration required");
        assert!(valid_anchor_duration(duration));
        run_live_direct_foreground(Track {
            id: format!("youtube:{id}"),
            provider: "youtube".into(),
            provider_id: id.into(),
            source_url: format!("https://www.youtube.com/watch?v={id}"),
            title: title.into(),
            duration_seconds: Some(duration),
            ..Track::default()
        })
        .await;
    }

    async fn run_live_direct_foreground(track: Track) {
        assert_eq!(
            std::env::var("BURRATA_DIRECT_YOUTUBE_LIVE").as_deref(),
            Ok("1"),
            "requires explicit live diagnostic opt-in"
        );
        assert_eq!(
            std::env::var("BURRATA_DIRECT_YOUTUBE_EXPERIMENT").as_deref(),
            Ok("1"),
            "requires explicit direct resolver opt-in"
        );
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::storage_open::open_store(&directory.path().join("live-direct.sqlite")).unwrap(),
        );
        let connections = Arc::new(burrata_providers::connections::ConnectionManager::new(
            store.clone(),
        ));
        let manager = crate::acquisition_host::playback_test_manager(store.clone(), connections);
        let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources/tools")
            .join(burrata_providers::tools::target_triple())
            .join(if cfg!(windows) {
                "ffmpeg.exe"
            } else {
                "ffmpeg"
            });
        assert!(ffmpeg.is_file(), "bundled decoder asset is required");
        let mut settings = store.settings().unwrap();
        settings.ffmpeg_path = ffmpeg.to_string_lossy().into_owned();
        store.save_settings(&settings).unwrap();
        let (_stop, cancel) = watch::channel(false);
        let started = Instant::now();
        let original_deadline = started + Duration::from_secs(20);
        let result = resolve_with_trace_context_excluding_until_attempt_limit(
            &store,
            &manager,
            &track,
            None,
            cancel.clone(),
            Some("native-direct-live-matthew".into()),
            None,
            None,
            &[],
            PlaybackDeadline::at(tokio::time::Instant::from_std(original_deadline)),
            2,
        )
        .await;
        let resolve_ms = started.elapsed().as_secs_f64() * 1000.;
        let resolved = match result {
            Ok(resolved) => resolved,
            Err(error) => {
                eprintln!(
                    "{}",
                    json!({"experiment":"production-direct-youtube-foreground-v1",
                        "videoId":track.provider_id,"ok":false,"origin":null,
                        "failure":"RESOLUTION_FAILED","policy":burrata_core::playback_failure::classify(&error),
                        "resolveMs":resolve_ms,"firstPcmFromStartMs":null,"decodedFrames":0,
                        "qualification":false,"physicalAudibilityMeasured":false,"catalogProof":false})
                );
                panic!("production direct resolution failed; safe failure evidence retained above");
            }
        };
        let direct = resolved.origin == ResolvedSourceOrigin::DirectYoutube;
        let exact_unknown_chapters = resolved
            .candidate
            .as_ref()
            .is_some_and(|candidate| candidate.id == track.id && candidate.chapters.is_none());
        if !direct || !exact_unknown_chapters {
            eprintln!(
                "{}",
                json!({"experiment":"production-direct-youtube-foreground-v1",
                    "videoId":track.provider_id,"ok":false,
                    "origin":if direct {"direct_youtube"} else {"existing"},
                    "failure":if direct {"DIRECT_IDENTITY_OR_CHAPTER_STATE_CHANGED"} else {"DIRECT_PATH_FELL_BACK"},
                    "resolveMs":resolve_ms,"firstPcmFromStartMs":null,"decodedFrames":0,
                    "qualification":false,"physicalAudibilityMeasured":false,"catalogProof":false})
            );
            panic!("direct path did not qualify; original fallback/state evidence retained above");
        }
        let before_decode_ms = started.elapsed().as_secs_f64() * 1000.;
        let pcm = burrata_engine::native_output::direct_pcm_experiment::collect_until(
            resolved.source,
            0.,
            5.,
            original_deadline,
            cancel,
        )
        .await;
        let ok = pcm.ok && pcm.decoded_frames >= 240_000 && pcm.first_pcm_ms.is_some();
        eprintln!(
            "{}",
            json!({"experiment":"production-direct-youtube-foreground-v1",
                "videoId":track.provider_id,"ok":ok,"origin":"direct_youtube",
                "resolveMs":resolve_ms,
                "firstPcmFromStartMs":pcm.first_pcm_ms.map(|first|before_decode_ms+first),
                "decodedFrames":pcm.decoded_frames,"failure":pcm.failure,
                "wallMs":started.elapsed().as_secs_f64()*1000.,
                "qualification":false,"physicalAudibilityMeasured":false,"catalogProof":false})
        );
        assert!(
            ok,
            "finite PCM failed; safe original outcome retained above"
        );
    }

    #[tokio::test]
    #[ignore = "explicit public-network opt-in; exact selected video, production resolver/access and bounded decoder PCM only"]
    async fn live_exact_parsed_artist_caption_decodes_head_and_tail() {
        assert_eq!(
            std::env::var("BURRATA_EXACT_YOUTUBE_CAPTION_LIVE").as_deref(),
            Ok("1")
        );
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::storage_open::open_store(&directory.path().join("direct-wiring.sqlite"))
                .unwrap(),
        );
        let connections = Arc::new(burrata_providers::connections::ConnectionManager::new(
            store.clone(),
        ));
        let manager = crate::acquisition_host::playback_test_manager(store, connections);
        let mut track = Track {
            id: "youtube:E5tcWnrhMCY".into(),
            provider: "youtube".into(),
            provider_id: "E5tcWnrhMCY".into(),
            source_url: "https://www.youtube.com/watch?v=E5tcWnrhMCY".into(),
            title: "Introducing  -1997  -FULL ALBUM".into(),
            artist: "Rubén González".into(),
            duration_seconds: Some(3377.),
            provenance: json!({"sourceKind":"audioSearch","artistSource":"inferred_from_title"}),
            ..Track::default()
        };
        track.duration_seconds = Some(3377.);
        let store = manager.alias_store();
        let tools = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources/tools")
            .join(burrata_providers::tools::target_triple());
        let mut settings = store.settings().unwrap();
        settings.ffmpeg_path = tools
            .join(if cfg!(windows) {
                "ffmpeg.exe"
            } else {
                "ffmpeg"
            })
            .to_string_lossy()
            .into_owned();
        store.save_settings(&settings).unwrap();
        let (_stop, cancel) = watch::channel(false);
        let started = std::time::Instant::now();
        let deadline = PlaybackDeadline::after(Duration::from_secs(20));
        let resolved = resolve_with_trace_context_excluding_until_attempt_limit(
            &store,
            &manager,
            &track,
            None,
            cancel.clone(),
            Some("native-exact-parsed-caption-live".into()),
            None,
            None,
            &[],
            deadline,
            2,
        )
        .await
        .unwrap_or_else(|error| {
            panic!(
                "exact source resolution failed: {:?}",
                burrata_core::playback_failure::classify(&error).category
            )
        });
        assert_eq!(resolved.origin, ResolvedSourceOrigin::DirectYoutube);
        assert_eq!(
            resolved.candidate.as_ref().unwrap().id,
            "youtube:E5tcWnrhMCY"
        );
        assert_eq!(resolved.duration, Some(3377.));
        let resolve_ms = started.elapsed().as_secs_f64() * 1000.;
        for position in [0., 3370.] {
            let pcm = burrata_engine::native_output::direct_pcm_experiment::collect_until(
                resolved.source.clone(),
                position,
                2.,
                std::time::Instant::now() + Duration::from_secs(15),
                cancel.clone(),
            )
            .await;
            eprintln!(
                "{}",
                json!({"experiment":"exact-parsed-artist-caption", "videoId":"E5tcWnrhMCY",
                "positionSeconds":position,"resolveMs":resolve_ms,"ok":pcm.ok,"decodedFrames":pcm.decoded_frames,
                "firstPcmMs":pcm.first_pcm_ms,"physicalAudibilityMeasured":false})
            );
            assert!(
                pcm.ok && pcm.decoded_frames >= 96_000,
                "exact source must decode at head and near tail"
            );
        }
        // Reproduce an explicit source click with a custom display label. The
        // selected source ID, canonical URLs and fresh duration remain unchanged.
        let mut relabeled = track.clone();
        relabeled.title = "My selected album session".into();
        let selected = linked_candidate_for_tests(&relabeled).unwrap();
        let pinned = resolve_with_trace_context_excluding_until_attempt_limit(
            &store,
            &manager,
            &relabeled,
            Some(selected),
            cancel.clone(),
            Some("native-exact-relabeled-caption-live".into()),
            None,
            None,
            &[],
            PlaybackDeadline::after(Duration::from_secs(20)),
            2,
        )
        .await
        .unwrap_or_else(|error| {
            panic!(
                "pinned exact source failed: {:?}",
                burrata_core::playback_failure::classify(&error).category
            )
        });
        assert_eq!(pinned.origin, ResolvedSourceOrigin::DirectYoutube);
        assert_eq!(pinned.candidate.as_ref().unwrap().id, "youtube:E5tcWnrhMCY");
    }
}

#[cfg(unix)]
mod saved_startup_live {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    #[ignore = "explicit public-provider startup comparison using isolated fixture rows and no audio device"]
    async fn live_bacc_saved_discogs_fixture_versus_fresh_source_lookup() {
        assert_eq!(
            std::env::var("BURRATA_LIVE_BACC_STARTUP").as_deref(),
            Ok("1"),
            "explicit live provider test opt-in is required"
        );
        let fixture: Vec<Track> = serde_json::from_str(include_str!(
            "../../scripts/performance/fixtures/nipsey-saved-tracks.json"
        ))
        .unwrap();
        let saved_fixture = fixture.into_iter().next().unwrap();
        assert_eq!(saved_fixture.title, "Bacc Of The Bach");
        let resources = std::path::PathBuf::from(
            std::env::var_os("BURRATA_LIVE_BACC_RESOURCES").expect("packaged tool resources"),
        );
        burrata_providers::tools::initialize(crate::provider_env(resources.clone()));
        let helper_state = tempfile::tempdir().unwrap();
        let server = resources.join("youtube-support/bgutil/server/build/main.js");
        let plugin = resources.join("youtube-support/bgutil/plugin");
        assert!(
            server.is_file() && plugin.is_dir(),
            "managed YouTube support"
        );
        let manager = crate::youtube_support::YouTubeSupportManager::new(
            helper_state.path(),
            burrata_providers::tools::bundled_executable("yt-dlp").expect("packaged yt-dlp"),
            Some(burrata_providers::tools::bundled_executable("node").expect("packaged Node")),
            Some(server),
            Some(plugin),
        );
        crate::youtube_support::initialize_global(manager.clone()).unwrap();
        let mut failures = Vec::new();
        let public_discogs =
            std::env::var("BURRATA_LIVE_BACC_PUBLIC_DISCOGS").as_deref() == Ok("1");
        let modes: &[&str] = if public_discogs {
            &["saved_discogs_fixture_with_public_discogs"]
        } else {
            &["saved_discogs_fixture", "fresh_provider_lookup"]
        };
        for &mode in modes {
            let workspace = tempfile::tempdir().unwrap();
            let store = Arc::new(
                crate::storage_open::open_store(&workspace.path().join("live-startup.sqlite"))
                    .unwrap(),
            );
            store
                .set_json_preference("connections", &json!({"discogsEnabled": public_discogs}))
                .unwrap();
            if public_discogs {
                // The comparison must use anonymous public data only. This
                // private preference suppresses OS keyring reads for Discogs.
                store
                    .set_json_preference("connections_session_only", &json!(["discogs"]))
                    .unwrap();
            }
            let mut settings = store.settings().unwrap();
            settings.preferred_streaming_source = "youtube".into();
            settings.streaming_fallback_enabled = true;
            settings.streaming_fallback_sources = vec!["youtube".into(), "soundcloud".into()];
            settings.matching_level = burrata_providers::recording_match::MatchLevel::Balanced;
            store.save_settings(&settings).unwrap();
            let connections = Arc::new(burrata_providers::connections::ConnectionManager::new(
                store.clone(),
            ));
            if public_discogs {
                assert!(connections.settings().unwrap().discogs_enabled);
                assert_eq!(connections.credential("discogs").unwrap(), None);
            }
            let acquisition =
                crate::acquisition_host::playback_test_manager(store.clone(), connections);

            let mut track = saved_fixture.clone();
            if mode != "fresh_provider_lookup" {
                store.save_track(&track).unwrap();
                track = store.get_track(&track.id).unwrap().unwrap();
            } else {
                let provenance = track.provenance.as_object_mut().unwrap();
                for key in ["audioCandidate", "candidateUrl", "audioMatchStatus"] {
                    provenance.remove(key);
                }
            }

            let (_stop, cancel) = watch::channel(false);
            let started = std::time::Instant::now();
            let deadline = PlaybackDeadline::after(Duration::from_secs(20));
            let timings = Arc::new(Mutex::new(Vec::new()));
            let sink = timings.clone();
            let trace = SourceTrace::new(Some(format!("native-live-bacc-{mode}")), None, None)
                .with_test_sink(Arc::new(move |event| {
                    if matches!(
                        event["phase"].as_str(),
                        Some(
                            "mapping_resolve_end"
                                | "catalog_duration_lookup_end"
                                | "search_end"
                                | "extraction_end"
                                | "full_identity_check"
                                | "extract_and_validate_end"
                        )
                    ) {
                        sink.lock().unwrap().push(json!({
                            "phase":event["phase"],
                            "elapsedMs":event["elapsedMs"],
                            "provider":event["provider"],
                            "ok":event["details"]["ok"],
                            "accepted":event["details"]["accepted"],
                        }));
                    }
                }));
            let resolved = within_shared_deadline(
                deadline,
                Box::pin(resolve_inner(
                    &store,
                    &acquisition,
                    &track,
                    None,
                    cancel.clone(),
                    &trace,
                    &[],
                    deadline,
                    2,
                    false,
                )),
            )
            .await;
            let resolved_ms = started.elapsed().as_millis();
            let mut evidence = json!({
                "mode":mode,
                "resolveMs":resolved_ms,
                "timings":*timings.lock().unwrap()
            });
            match resolved {
                Err(error) => {
                    let failure = burrata_core::playback_failure::classify(&error);
                    evidence["failure"] = json!(failure.category);
                    evidence["httpStatus"] = json!(failure.http_status);
                    failures.push(mode);
                }
                Ok(resolved) => {
                    evidence["provider"] =
                        json!(resolved.candidate.as_ref().map(|c| c.provider.as_str()));
                    let pcm = burrata_engine::native_output::direct_pcm_experiment::collect_until(
                        resolved.source,
                        0.0,
                        1.0,
                        started + Duration::from_secs(20),
                        cancel,
                    )
                    .await;
                    evidence["decodeFirstPcmMs"] = json!(pcm.first_pcm_ms);
                    evidence["decodedFrames"] = json!(pcm.decoded_frames);
                    if !pcm.ok || pcm.decoded_frames == 0 || pcm.first_pcm_ms.is_none() {
                        failures.push(mode);
                    }
                }
            }
            eprintln!("{evidence}");
        }
        manager.shutdown().await.unwrap();
        assert!(
            failures.is_empty(),
            "startup comparison failures: {failures:?}"
        );
    }
}
