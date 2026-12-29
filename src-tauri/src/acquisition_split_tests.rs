//! Tests split out of acquisition, bandcamp_fallback and bandcamp_linked_album
//! when those moved to `burrata-providers`: each needs the app's real
//! `SourceTrace`, `playback_diagnostics`, staged recognition or the native
//! output's PCM collector, none of which the providers crate can see.
use crate::playback_sources::SourceTrace;
use burrata_core::models::*;
use burrata_providers::{acquisition::*, playback_util::PlaybackDeadline, test_support};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

mod acquisition_cases {
    use super::*;

    #[cfg(unix)]
    fn fake_tool(script: &str) -> (tempfile::TempDir, Settings) {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("fake-yt-dlp");
        // Publish the executable only after its contents are fully written and
        // its writable handle has closed. This avoids a transient ETXTBSY when
        // parallel tests start the fake tool on filesystems that observe the
        // create/write/execute sequence more strictly.
        let staging = directory.path().join("fake-yt-dlp.staging");
        std::fs::write(&staging, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::rename(staging, &executable).unwrap();
        let settings = Settings {
            yt_dlp_path: executable.to_string_lossy().into(),
            ..Default::default()
        };
        (directory, settings)
    }

    #[test]
    fn stream_context_exports_authorization_presence_without_values() {
        let url = url::Url::parse("https://r1.googlevideo.com/videoplayback?expire=1&sig=canary&pot=private&ip=192.0.2.1&n=secret").unwrap();
        let audio = PreviewAudio {
            selected_format_id: Some("140".into()),
            expected_content_length: Some(1234),
            provider_session: None,
            url: url.to_string(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: None,
            resolved_provider_id: None,
            chapters: None,
            headers: vec![],
        };
        let safe =
            crate::playback_diagnostics::sanitize_details(stream_diagnostic_context(&url, &audio));
        assert_eq!(safe["poTokenPresent"], true);
        assert_eq!(safe["signaturePresent"], true);
        assert_eq!(safe["streamExpirySecondsRemaining"], 0);
        let encoded = serde_json::to_string(&safe).unwrap();
        for secret in ["canary", "private", "192.0.2.1", "secret"] {
            assert!(!encoded.contains(secret));
        }
    }

    fn synthetic_wave(source: &Path) {
        let samples = 60u32 * 8000;
        let mut wave = Vec::with_capacity((44 + samples * 2) as usize);
        wave.extend_from_slice(b"RIFF");
        wave.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        wave.extend_from_slice(b"WAVEfmt ");
        wave.extend_from_slice(&16u32.to_le_bytes());
        wave.extend_from_slice(&1u16.to_le_bytes());
        wave.extend_from_slice(&1u16.to_le_bytes());
        wave.extend_from_slice(&8000u32.to_le_bytes());
        wave.extend_from_slice(&16000u32.to_le_bytes());
        wave.extend_from_slice(&2u16.to_le_bytes());
        wave.extend_from_slice(&16u16.to_le_bytes());
        wave.extend_from_slice(b"data");
        wave.extend_from_slice(&(samples * 2).to_le_bytes());
        for n in 0..samples {
            wave.extend_from_slice(&(((n % 200) as i16 * 100) - 10_000).to_le_bytes());
        }
        std::fs::write(source, wave).unwrap();
    }

    #[tokio::test]
    async fn missing_second_excerpt_preserves_only_explicit_soulseek_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.wav");
        synthetic_wave(&path);
        let db = dir.path().join("library.sqlite");
        let store = test_support::open_store(&db).unwrap();
        let mut settings = store.settings().unwrap();
        settings.download_audio_verification_enabled = true;
        settings.matching_level = crate::recording_match::MatchLevel::Balanced;
        store.save_settings(&settings).unwrap();
        let track = Track {
            id: "catalog:synthetic".into(),
            provider: "catalog".into(),
            provider_id: "synthetic".into(),
            artist: "Synthetic Artist".into(),
            title: "Synthetic Song".into(),
            duration_seconds: Some(60.),
            isrc: Some("USABC2600001".into()),
            ..Default::default()
        };
        let (_stop, cancel) = idle_cancel();
        let row = |id: &str| Candidate {
            provider: "slskd".into(),
            id: id.into(),
            ..Default::default()
        };
        for mode in ["conflict", "matching", "missing"] {
            let (result, calls) = crate::staged_recognition::with_synthetic_recognition(
                move |index| {
                    if index == 1 || mode == "missing" {
                        return Ok(None);
                    }
                    let (artist, title) = if mode == "conflict" {
                        ("Other Singer", "Red Aeroplane")
                    } else {
                        ("Synthetic Artist", "Synthetic Song")
                    };
                    Ok(Some(crate::radio::RadioTrackMetadata {
                        station_id: "synthetic".into(),
                        artist: artist.into(),
                        title: title.into(),
                        identifiers: None,
                        album: None,
                        year: None,
                        artwork_url: None,
                        source_url: String::new(),
                        observed_at: None,
                        metadata_confidence: "synthetic".into(),
                    }))
                },
                Box::pin(crate::staged_recognition::verify_staged_file(
                    &store,
                    &track,
                    &track,
                    &dir,
                    &path,
                    true,
                    settings.matching_level,
                    &cancel,
                )),
            )
            .await;
            assert_eq!(calls, if mode == "missing" { 1 } else { 2 });
            let decision = test_support::soulseek_recognition(&store, &track, &row(mode), result);
            if mode == "conflict" {
                assert_eq!(
                    decision.err().as_deref(),
                    Some("Recognized audio did not establish the requested recording")
                );
            } else {
                assert!(matches!(decision, Ok(None)));
            }
            assert!(store.list_assets().unwrap().is_empty());
        }
        drop(store);
        let reopened = test_support::open_store(&db).unwrap();
        for mode in ["conflict", "matching", "missing"] {
            assert_eq!(
                test_support::soulseek_refused(&reopened, &track, &row(mode)),
                mode == "conflict"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn uncertain_acquisition_publishes_only_verified_bytes_and_cleans_failed_transfers() {
        for scenario in [
            "success",
            "strong",
            "disabled",
            "queued-disabled",
            "wrong-isrc",
            "inconsistent",
            "live-version",
            "unrecognized",
            "revoked",
            "cancelled",
        ] {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("synthetic.wav");
            synthetic_wave(&source);
            let metadata = serde_json::json!({"id":"12345","webpage_url":"https://soundcloud.com/synthetic/verification",
                "title":"Synthetic Song","artist":if scenario == "strong" {Some("Synthetic Artist")} else {None},
                "duration":60,"ext":"wav","formats":[{"format_id":"audio","ext":"wav","acodec":"pcm_s16le","vcodec":"none","abr":128,"asr":8000,"url":"https://soundcloud.com/synthetic/audio.wav"}]});
            let quoted_source = format!("'{}'", source.to_string_lossy().replace('\'', "'\\''"));
            let script = format!(
                r#"case "$*" in *--dump-single-json*) cat <<'JSON'
{metadata}
JSON
exit 0;; esac
output=''
while [ "$#" -gt 0 ]; do
  case "$1" in -o) shift; output="$1";; esac
  shift
done
destination="${{output%/*}}/source.wav"
cp {quoted_source} "$destination"
printf 'BURRATA_FILE "%s"\n' "$destination"
"#
            );
            let (_tool, mut settings) = fake_tool(&script);
            settings.music_directory = directory
                .path()
                .join("music")
                .to_string_lossy()
                .into_owned();
            settings.download_audio_verification_enabled = scenario != "disabled";
            // The job snapshot below was created under Strict ("balanced").
            settings.matching_level = crate::recording_match::MatchLevel::Balanced;
            std::fs::create_dir(&settings.music_directory).unwrap();
            let store = Arc::new(
                test_support::open_store(&directory.path().join("library.sqlite")).unwrap(),
            );
            store.save_settings(&settings).unwrap();
            let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
            let manager =
                crate::acquisition_host::playback_test_manager(store.clone(), connections);
            let track = Track {
                id: format!("catalog:synthetic:{}", uuid::Uuid::new_v4()),
                provider: "catalog".into(),
                title: "Synthetic Song".into(),
                artist: "Synthetic Artist".into(),
                duration_seconds: Some(60.0),
                isrc: Some("USABC2600001".into()),
                provenance: serde_json::json!({"downloadMatchingLevel":"balanced","downloadAudioVerificationEnabled":scenario != "queued-disabled"}),
                ..Default::default()
            };
            let mut track = track;
            track.provider_id = track.id.strip_prefix("catalog:").unwrap().to_owned();
            let track = store.cache_track(&track).unwrap();
            let candidate = candidate_from_json(&metadata, "soundcloud");
            let mut job: DownloadJob = serde_json::from_value(serde_json::json!({"id":uuid::Uuid::new_v4().to_string(),
                "track":track,"candidate":candidate,"state":"queued","progress":0,"error":null,"outputPath":null,"createdAt":"","outputProfile":"source"})).unwrap();
            let (stop, cancel) = idle_cancel();
            let callback_store = store.clone();
            let callback_stop = stop.clone();
            let mode = scenario.to_owned();
            let (result, calls) = crate::staged_recognition::with_synthetic_recognition(
                move |index| {
                    assert!(
                        callback_store.list_assets().unwrap().is_empty(),
                        "publication preceded recognition"
                    );
                    if mode == "revoked" {
                        let mut settings = callback_store.settings().unwrap();
                        settings.download_audio_verification_enabled = false;
                        callback_store.save_settings(&settings).unwrap();
                    }
                    if mode == "cancelled" {
                        callback_stop.send(true).unwrap();
                    }
                    if mode == "unrecognized" {
                        return Ok(None);
                    }
                    let isrc = if mode == "wrong-isrc" || (mode == "inconsistent" && index == 1) {
                        "USABC2600002"
                    } else {
                        "USABC2600001"
                    };
                    Ok(Some(crate::radio::RadioTrackMetadata {
                        station_id: "synthetic".into(),
                        artist: "Synthetic Artist".into(),
                        title: if mode == "live-version" {
                            "Synthetic Song (Live)"
                        } else {
                            "Synthetic Song"
                        }
                        .into(),
                        identifiers: Some(crate::recording_identity::RecognitionIdentifiers {
                            isrc: Some(isrc.into()),
                            ..Default::default()
                        }),
                        album: None,
                        year: None,
                        artwork_url: None,
                        source_url: String::new(),
                        observed_at: None,
                        metadata_confidence: "synthetic test response".into(),
                    }))
                },
                Box::pin(with_playback_test_public_addresses(Box::pin(
                    manager.acquire(&mut job, &settings, cancel),
                ))),
            )
            .await;
            let success = ["success", "strong"].contains(&scenario);
            assert_eq!(result.is_ok(), success, "{scenario}: {result:?}");
            // Data-loss round 3 moved the library record out of `acquire`: the
            // verified file is published, but the asset row is committed
            // atomically with job completion by `work` (commit_download_result).
            // So `acquire` alone never leaves an asset record, success or not;
            // the published file itself is checked by hash below.
            assert!(store.list_assets().unwrap().is_empty(), "{scenario}");
            let expected_calls = if ["strong", "disabled", "queued-disabled"].contains(&scenario) {
                0
            } else if ["unrecognized", "revoked", "cancelled"].contains(&scenario) {
                1
            } else {
                2
            };
            assert_eq!(calls, expected_calls, "{scenario}");
            if let Ok(asset) = result {
                assert_eq!(
                    crate::media::hash_file(Path::new(&asset.path)).unwrap(),
                    asset.hash
                );
            }
            let staging = PathBuf::from(&settings.music_directory).join(".burrata-staging");
            if staging.exists() {
                assert!(
                    std::fs::read_dir(staging).unwrap().all(|entry| !entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("verification-")),
                    "{scenario}"
                );
            }
            drop(stop);
        }
    }

    #[tokio::test]
    async fn preview_audio_joiner_cancellation_keeps_worker_identity_and_worker_alive() {
        let cache = std::sync::Arc::new(PreviewAudioCache::default());
        let (worker_cancel_tx, worker_cancel_rx) = watch::channel(false);
        let (worker_id_tx, worker_id_rx) = tokio::sync::oneshot::channel();
        let worker_release = std::sync::Arc::new(tokio::sync::Notify::new());
        let worker = {
            let cache = cache.clone();
            let worker_release = worker_release.clone();
            tokio::spawn(async move {
                cache
                    .get_or_resolve_cancelled(
                        "internal-test-key".into(),
                        worker_cancel_rx,
                        None,
                        move |worker_id| async move {
                            let _ = worker_id_tx.send(worker_id);
                            worker_release.notified().await;
                            Ok(PreviewAudio {
                                provider_session: None,
                                url: "https://cdn.example/audio".into(),
                                mime_type: "audio/mp4".into(),
                                codec: Some("aac".into()),
                                bitrate_kbps: None,
                                duration_seconds: None,
                                selected_format_id: None,
                                selected_format_has_video: false,
                                source_metadata: None,
                                resolved_title: None,
                                resolved_provider_id: None,
                                chapters: None,
                                expected_content_length: None,
                                headers: vec![],
                            })
                        },
                    )
                    .await
            })
        };
        let worker_id = worker_id_rx.await.unwrap();
        assert_eq!(
            cache
                .in_flight
                .lock()
                .unwrap()
                .get("internal-test-key")
                .unwrap()
                .trace_id,
            worker_id,
        );
        let worker_trace = SourceTrace::new(None, None, None);
        assert_eq!(
            worker_trace.with_shared_lookup(worker_id).payload(
                "lookup",
                "youtube",
                serde_json::json!({})
            )["sharedLookupId"],
            worker_id.to_string(),
        );

        let (joiner_cancel_tx, joiner_cancel_rx) = watch::channel(false);
        let (joiner_invoked_tx, mut joiner_invoked_rx) = tokio::sync::oneshot::channel();
        let joiner = {
            let cache = cache.clone();
            tokio::spawn(async move {
                cache
                    .get_or_resolve_cancelled(
                        "internal-test-key".into(),
                        joiner_cancel_rx,
                        None,
                        move |_| async move {
                            let _ = joiner_invoked_tx.send(());
                            Err("joiner should not start a second worker".into())
                        },
                    )
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let joined = cache
                    .in_flight
                    .lock()
                    .unwrap()
                    .get("internal-test-key")
                    .is_some_and(|flight| Arc::strong_count(flight) >= 3);
                if joined {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("second caller joined the shared worker");
        joiner_cancel_tx.send_replace(true);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), joiner)
                .await
                .expect("cancelled caller completed")
                .unwrap()
                .unwrap_err(),
            "Cancelled"
        );
        assert!(joiner_invoked_rx.try_recv().is_err());
        assert_eq!(
            cache
                .in_flight
                .lock()
                .unwrap()
                .get("internal-test-key")
                .unwrap()
                .trace_id,
            worker_id
        );
        worker_release.notify_one();
        assert!(tokio::time::timeout(Duration::from_secs(2), worker)
            .await
            .expect("uncancelled worker completed")
            .unwrap()
            .is_ok());
        worker_cancel_tx.send_replace(true);
    }

    #[tokio::test]
    async fn preview_probe_error_classes_use_only_reqwest_categories() {
        use std::io::Read;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let _ = socket.read(&mut request).unwrap();
            std::thread::sleep(Duration::from_millis(150));
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(25))
            .build()
            .unwrap();
        let events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let output = events.clone();
        let trace = SourceTrace::new(None, None, None)
            .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
        let (_cancel_tx, cancel) = watch::channel(false);
        let url = url::Url::parse(&format!("http://{address}/probe-private-url")).unwrap();
        let error = send_preview_range(
            &client,
            &url,
            &[],
            (0, 1023),
            cancel,
            Some(trace.into()),
            "youtube",
            "head",
        )
        .await
        .unwrap_err();
        assert_eq!(error, "Audio stream head check timed out");
        let events = events.lock().unwrap();
        let end = events
            .iter()
            .find(|event| event["phase"] == "stream_probe_end")
            .unwrap();
        assert_eq!(end["details"]["errorClass"], "timeout");
        assert!(end["details"]["status"].is_null());
        let serialized = serde_json::to_string(&*events).unwrap();
        assert!(!serialized.contains("probe-private-url"));
        assert!(!serialized.contains("127.0.0.1"));
        drop(events);
        server.join().unwrap();

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_address = closed.local_addr().unwrap();
        drop(closed);
        let connect = reqwest::Client::builder()
            .no_proxy()
            // Windows can retry a refused TCP connection beyond two seconds.
            // Allow the OS error to arrive rather than testing our timeout.
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap()
            .get(format!("http://{closed_address}/probe"))
            .send()
            .await
            .unwrap_err();
        assert_eq!(preview_probe_error_class(&connect), "connect");

        let request = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get("http://127.0.0.1:1/probe")
            .header("not a valid header name", "value")
            .send()
            .await
            .unwrap_err();
        assert_eq!(preview_probe_error_class(&request), "malformed");
    }

    #[tokio::test]
    async fn preview_probe_error_classifies_truncated_local_response_body() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let _ = socket.read(&mut request).unwrap();
            write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-1023/1024\r\nContent-Length: 1024\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\n").unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let output = events.clone();
        let trace = SourceTrace::new(None, None, None)
            .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
        let url = url::Url::parse(&format!("http://{address}/probe-private-url")).unwrap();
        let (_cancel_tx, mut cancel) = watch::channel(false);
        let response = send_preview_range(
            &client,
            &url,
            &[],
            (0, 1023),
            cancel.clone(),
            Some(trace.clone().into()),
            "youtube",
            "head",
        )
        .await
        .unwrap();
        let error = validate_preview_range(
            response,
            (0, 1023),
            1024,
            &mut cancel,
            Some(trace.into()),
            "youtube",
            "head",
        )
        .await
        .unwrap_err();
        assert_eq!(
            error,
            "Audio stream head check failed due to a network error"
        );
        let events = events.lock().unwrap();
        let body_end = events
            .iter()
            .find(|event| event["phase"] == "stream_probe_body_end")
            .unwrap();
        assert_eq!(body_end["details"]["errorClass"], "body");
        assert!(!serde_json::to_string(&*events)
            .unwrap()
            .contains("probe-private-url"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn traced_playback_candidate_cache_reports_observed_miss_then_hit_only() {
        use std::sync::{Arc, Mutex};
        let cache = CandidateSearchCache::default();
        let events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let trace = || {
            let events = events.clone();
            SourceTrace::new(None, None, Some(7))
                .with_event_provider("youtube")
                .with_test_sink(Arc::new(move |value| events.lock().unwrap().push(value)))
        };
        let (_tx, cancel) = idle_cancel();
        let found = cache
            .get_or_search_cancelled_traced(
                "private-playback-key".into(),
                cancel.clone(),
                trace().into(),
                || async {
                    Ok(vec![Candidate {
                        id: "youtube:fixture".into(),
                        ..Candidate::default()
                    }])
                },
            )
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            events.lock().unwrap()[0]["phase"],
            "playback_candidate_search_cache_miss"
        );
        assert_eq!(events.lock().unwrap()[0]["details"]["waitedForGate"], false);
        assert!(events.lock().unwrap()[0]["details"]["observedElapsedMs"].is_number());

        let hit = cache
            .get_or_search_cancelled_traced(
                "private-playback-key".into(),
                cancel,
                trace().into(),
                || async { Err("cache-hit-loader-was-invoked".into()) },
            )
            .await
            .unwrap();
        assert_eq!(hit.len(), 1);
        let events = events.lock().unwrap();
        assert_eq!(events[1]["phase"], "playback_candidate_search_cache_hit");
        assert_eq!(events[1]["details"]["resultCount"], 1);
        assert!(!events[1].to_string().contains("private-playback-key"));
    }

    #[tokio::test]
    async fn traced_playback_candidate_cache_distinguishes_waited_hit() {
        use std::sync::{Arc, Mutex};
        use tokio::sync::oneshot;
        let cache = Arc::new(CandidateSearchCache::default());
        let (owner_started_tx, owner_started_rx) = oneshot::channel();
        let (release_owner_tx, release_owner_rx) = oneshot::channel();
        let owner_cache = cache.clone();
        let owner = tokio::spawn(async move {
            owner_cache
                .get_or_search("waited-hit-key".into(), || async move {
                    let _ = owner_started_tx.send(());
                    let _ = release_owner_rx.await;
                    Ok(vec![Candidate {
                        id: "youtube:fixture".into(),
                        ..Candidate::default()
                    }])
                })
                .await
        });
        owner_started_rx.await.unwrap();

        let events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let traced_events = events.clone();
        let trace = SourceTrace::new(None, None, Some(9))
            .with_event_provider("youtube")
            .with_test_sink(Arc::new(move |value| {
                traced_events.lock().unwrap().push(value)
            }));
        let (_tx, cancel) = idle_cancel();
        let waiter = cache.get_or_search_cancelled_traced(
            "waited-hit-key".into(),
            cancel,
            trace.into(),
            || async { Err("waited-cache-hit-loader-was-invoked".into()) },
        );
        tokio::pin!(waiter);
        assert!(matches!(
            futures_util::poll!(waiter.as_mut()),
            std::task::Poll::Pending
        ));
        release_owner_tx.send(()).unwrap();
        assert_eq!(owner.await.unwrap().unwrap().len(), 1);
        assert_eq!(waiter.await.unwrap().len(), 1);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0]["phase"],
            "playback_candidate_search_cache_waited_hit"
        );
        assert_eq!(events[0]["details"]["resultCount"], 1);
        assert!(!events[0].to_string().contains("waited-hit-key"));
    }

    #[tokio::test]
    async fn preview_audio_cache_hit_is_correlated_but_emits_no_monochrome_probe() {
        let events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let output = events.clone();
        let trace = SourceTrace::new(Some("native-fruit-start".into()), None, None)
            .with_event_provider("monochrome")
            .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
        let cache = PreviewAudioCache::default();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let audio = || PreviewAudio {
            provider_session: None,
            url: "https://tracks.monochrome.st/track/239910648984977408".into(),
            mime_type: "audio/flac".into(),
            codec: Some("flac".into()),
            bitrate_kbps: None,
            duration_seconds: Some(181.4),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: None,
            resolved_provider_id: None,
            chapters: Some(vec![]),
            expected_content_length: None,
            headers: vec![],
        };

        let worker_trace = trace.clone();
        let probe_cancel = cancel_rx.clone();
        cache
            .get_or_resolve_cancelled(
                "pinned-monochrome-recording".into(),
                cancel_rx.clone(),
                Some(trace.clone().into()),
                move |lookup_id| async move {
                    traced_monochrome_probe(
                        Some(worker_trace.with_shared_lookup(lookup_id).into()),
                        probe_cancel,
                        tokio::time::Instant::now() + Duration::from_secs(1),
                        || async { Ok(crate::models::Candidate::default()) },
                    )
                    .await
                    .unwrap();
                    Ok(audio())
                },
            )
            .await
            .unwrap();
        let first_events = events.lock().unwrap().len();

        cache
            .get_or_resolve_cancelled(
                "pinned-monochrome-recording".into(),
                cancel_rx,
                Some(trace.into()),
                |_| async { panic!("cache hit must not invoke the probe worker") },
            )
            .await
            .unwrap();
        drop(cancel_tx);

        let events = events.lock().unwrap();
        let second = &events[first_events..];
        assert!(second
            .iter()
            .any(|event| event["phase"] == "preview_audio_cache_hit"));
        assert!(!second
            .iter()
            .any(|event| event["phase"] == "monochrome_probe_start"));
        assert!(!second
            .iter()
            .any(|event| event["phase"] == "monochrome_probe_end"));
        assert!(second
            .iter()
            .all(|event| event["nativeOperationId"] == "native-fruit-start"));
        assert!(second.iter().all(|event| event["provider"] == "monochrome"));
    }

    #[tokio::test]
    async fn monochrome_probe_trace_marks_explicit_cancel_and_outer_deadline_drop() {
        let events = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let output = events.clone();
        let trace = SourceTrace::new(Some("native-fruit-start".into()), None, None)
            .with_event_provider("monochrome")
            .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
        let lookup_id = uuid::Uuid::new_v4();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let cancel_trace = trace.clone().with_shared_lookup(lookup_id);
        let cancelled_probe = tokio::spawn(async move {
            traced_monochrome_probe(
                Some(cancel_trace.into()),
                cancel_rx,
                tokio::time::Instant::now() + Duration::from_secs(1),
                || async move {
                    let _ = started_tx.send(());
                    std::future::pending::<Result<crate::models::Candidate, String>>().await
                },
            )
            .await
        });
        started_rx.await.unwrap();
        cancel_tx.send(true).unwrap();
        assert_eq!(cancelled_probe.await.unwrap().unwrap_err(), "Cancelled");

        let (deadline_sender, deadline_cancel) = watch::channel(false);
        let deadline_trace = trace.clone().with_shared_lookup(lookup_id);
        let deadline = tokio::time::timeout(
            Duration::from_millis(5),
            traced_monochrome_probe(
                Some(deadline_trace.clone().into()),
                deadline_cancel,
                tokio::time::Instant::now() + Duration::from_secs(1),
                std::future::pending::<Result<crate::models::Candidate, String>>,
            ),
        )
        .await;
        assert!(
            deadline.is_err(),
            "fixture must exercise future-drop cleanup"
        );
        deadline_trace.event(
            "resolution_end",
            "monochrome",
            serde_json::json!({"deadline":true,"cancelled":false}),
        );
        drop(deadline_sender);

        let events = events.lock().unwrap();
        let endings = events
            .iter()
            .filter(|event| event["phase"] == "monochrome_probe_end")
            .map(|event| event["details"]["outcome"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(endings, ["cancelled", "abandoned"]);
        assert!(events.iter().any(|event| {
            event["phase"] == "resolution_end" && event["details"]["deadline"] == true
        }));
        assert!(events.iter().all(|event| {
            event["nativeOperationId"] == "native-fruit-start"
                && event["sharedLookupId"] == lookup_id.to_string()
                && event["provider"] == "monochrome"
                && event.get("url").is_none()
                && event.get("headers").is_none()
                && event.get("title").is_none()
        }));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn provider_reset_fences_inflight_metadata_and_prepared_audio_before_access() {
        let output = serde_json::json!({
            "id":"sessiontest", "title":"Artist - Recording", "duration":180,
            "url":"https://rr1.googlevideo.com/videoplayback?token=private-primary",
            "acodec":"aac", "vcodec":"none", "protocol":"https", "ext":"m4a",
            "formats":[{"url":"https://rr1.googlevideo.com/videoplayback?token=private-alternate",
                "acodec":"opus", "vcodec":"none", "protocol":"https", "ext":"webm"}]
        });
        let (_tools, settings) = fake_tool(&format!("printf '%s\n' '{}'", output));
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            test_support::open_store(&directory.path().join("provider-reset.sqlite")).unwrap(),
        );
        let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let manager = crate::acquisition_host::playback_test_manager(store, connections);
        let candidate = Candidate {
            id: "youtube:sessiontest".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=sessiontest".into(),
            ..Candidate::default()
        };
        let reset_manager = manager.clone();
        let reset_trace =
            SourceTrace::new(None, None, None).with_test_sink(Arc::new(move |event| {
                if event["phase"] == "extraction_end" {
                    reset_manager.invalidate_playback_provider_session("youtube");
                }
            }));
        let (_tx, cancel) = idle_cancel();
        let deadline =
            burrata_providers::playback_util::PlaybackDeadline::after(Duration::from_secs(10));
        let reset_during_extraction = with_playback_test_public_addresses(
            manager.extract_playback_audio_traced_preparing_alternate(
                &candidate,
                &settings,
                cancel.clone(),
                reset_trace.into(),
                deadline,
                None,
            ),
        )
        .await;
        assert!(reset_during_extraction
            .unwrap_err()
            .contains("session changed"));

        let prepared = Arc::new(Mutex::new(None));
        let trace = SourceTrace::new(None, None, None);
        let audio = with_playback_test_public_addresses(
            manager.extract_playback_audio_traced_preparing_alternate(
                &candidate,
                &settings,
                cancel.clone(),
                trace.clone().into(),
                deadline,
                Some(prepared.clone()),
            ),
        )
        .await
        .unwrap();
        let alternate = prepared.lock().unwrap().take().unwrap();
        assert!(audio.provider_session_current() && alternate.provider_session_current());
        let profile = preview_audio_cache_key(&candidate, &settings, false);
        manager
            .playback_metadata_cache_for_test()
            .remember_profile_failure(&profile, "Audio source format is unavailable");
        assert!(manager
            .playback_metadata_cache_for_test()
            .profile_cooldown(&profile)
            .is_some());
        manager.invalidate_playback_provider_session("youtube");
        assert!(manager
            .playback_metadata_cache_for_test()
            .profile_cooldown(&profile)
            .is_none());
        assert!(!audio.provider_session_current() && !alternate.provider_session_current());
        let phases = Arc::new(Mutex::new(Vec::new()));
        let observed = phases.clone();
        let trace = trace.with_test_sink(Arc::new(move |event| {
            observed
                .lock()
                .unwrap()
                .push(event["phase"].as_str().unwrap().to_owned());
        }));
        assert!(manager
            .validate_playback_audio_traced(
                &candidate,
                audio,
                cancel.clone(),
                trace.clone().into(),
                deadline
            )
            .await
            .unwrap_err()
            .contains("session changed"));
        assert!(manager
            .extract_playback_audio_fresh_or_prepared_traced(
                &candidate,
                &settings,
                cancel,
                true,
                trace.into(),
                deadline,
                Some(alternate)
            )
            .await
            .unwrap_err()
            .contains("session changed"));
        assert!(
            phases.lock().unwrap().is_empty(),
            "a reset must fence before any CDN DNS/probe"
        );
    }
}

mod bandcamp_cases {
    use super::*;
    use burrata_providers::{
        acquisition::AcquisitionManager,
        bandcamp_fallback::{fingerprint, refresh, resolve, CACHE},
    };

    fn track() -> Track {
        Track {
            id: "radio_song:fixture".into(),
            provider: "radio_song".into(),
            provider_id: "fixture".into(),
            title: "Nighttime in the Backyard".into(),
            artist: "Lucas Santtana & Arto Lindsay".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    #[ignore = "Explicit reported unsaved Spotify/Bandcamp playback check; fetches public stream only"]
    async fn live_reported_unsaved_spotify_fallback_resolves_without_library_insertion() {
        let track: Track = serde_json::from_slice(
            &std::fs::read(
                std::env::var("BURRATA_UNSAVED_SPOTIFY_FIXTURE")
                    .expect("Explicit reported track fixture required"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(track.provider, "spotify");
        assert_eq!(track.title, "When Jesus Calls All His Children In");
        let root = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            test_support::open_store(&root.path().join("store.sqlite")).unwrap(),
        );
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_diagnostics(
            test_support::stub_acquisition_host(),
            store.clone(),
            connections,
        );
        let (_stop, cancel) = watch::channel(false);
        let source = resolve(
            &store,
            &acquisition,
            &track,
            &Settings::default(),
            cancel.clone(),
            SourceTrace::new(None, None, None).into(),
            PlaybackDeadline::after(Duration::from_secs(20)),
            &[],
            false,
        )
        .await
        .unwrap();
        assert_eq!(source.candidate.as_ref().unwrap().provider, "bandcamp");
        assert!((source.duration.unwrap() - 137.).abs() < 2.);
        assert!(
            store.get_track(&track.id).unwrap().is_none(),
            "playback must never publish an unsaved selection"
        );
        let pcm = burrata_engine::native_output::direct_pcm_experiment::collect_until(
            source.source,
            0.,
            3.,
            std::time::Instant::now() + Duration::from_secs(15),
            cancel,
        )
        .await;
        let pcm = serde_json::to_value(pcm).unwrap();
        assert_eq!(pcm["ok"], true, "native decode failed");
        assert!(store.get_track(&track.id).unwrap().is_none());
        eprintln!("Unsaved Spotify selection resolved to verified Bandcamp audio and decoded; no library entry created");
    }

    #[tokio::test]
    #[ignore = "Explicit public-network Bandcamp and Apple preview qualification"]
    async fn live_nighttime_verification_then_cached_foreground_playback() {
        assert_eq!(std::env::var("BURRATA_BANDCAMP_LIVE").as_deref(), Ok("1"));
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            test_support::open_store(&dir.path().join("library.sqlite")).unwrap(),
        );
        let original = track();
        store.save_track(&original).unwrap();
        let original = store.get_track(&original.id).unwrap().unwrap();
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_diagnostics(
            test_support::stub_acquisition_host(),
            store.clone(),
            connections,
        );
        let settings = Settings {
            ffmpeg_path: std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("resources/tools")
                .join(crate::tools::target_triple())
                .join(if cfg!(windows) {
                    "ffmpeg.exe"
                } else {
                    "ffmpeg"
                })
                .to_string_lossy()
                .into_owned(),
            ..Settings::default()
        };
        let (_stop, cancel) = watch::channel(false);
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = events.clone();
        let trace =
            SourceTrace::new(None, None, None).with_test_sink(std::sync::Arc::new(move |event| {
                captured.lock().unwrap().push(event)
            }));
        let first = resolve(
            &store,
            &acquisition,
            &original,
            &settings,
            cancel.clone(),
            trace.clone().into(),
            PlaybackDeadline::after(Duration::from_secs(20)),
            &[],
            false,
        )
        .await;
        let metadata_first_play_ready = first.is_ok();
        if metadata_first_play_ready {
            assert_eq!(
                store
                    .get_provider_cache(CACHE, &fingerprint(&original))
                    .unwrap()
                    .unwrap()["method"],
                "album-crosswalk-v1"
            );
        }
        events.lock().unwrap().clear();
        let started = std::time::Instant::now();
        let verified = resolve(
            &store,
            &acquisition,
            &original,
            &settings,
            cancel.clone(),
            trace.clone().into(),
            PlaybackDeadline::after(Duration::from_secs(45)),
            &[],
            true,
        )
        .await
        .unwrap();
        let verification_ms = started.elapsed().as_millis();
        let candidate = verified.candidate.unwrap();
        assert_eq!(candidate.id, "bandcamp:2065435071");
        let matching = &candidate.source_metadata.as_ref().unwrap()["matching"];
        assert_eq!(matching["assessment"]["action"], "accept");
        assert_ne!(matching["assessment"]["relationship"], "alternative");
        assert_eq!(matching["resolvedRecording"]["sourceId"], candidate.id);
        let proof = store
            .get_provider_cache(CACHE, &fingerprint(&original))
            .unwrap()
            .unwrap();
        assert_eq!(proof["method"], "album-crosswalk-v1");
        assert_eq!(proof["recordingMatch"], matching["assessment"]);
        assert_eq!(proof["candidate"]["id"], candidate.id);
        {
            let events = events.lock().unwrap();
            let assessment_event = events
                .iter()
                .find(|event| {
                    event["phase"] == "resolved_recording_assessment"
                        && event["provider"] == "bandcamp"
                })
                .expect("the accepted Bandcamp source emits the shared assessment");
            assert_eq!(assessment_event["details"]["sharedAction"], "accept");
            assert_eq!(
                assessment_event["details"]["sharedRelationship"],
                matching["assessment"]["relationship"]
            );
            assert_eq!(
                assessment_event["details"]["proofStrength"],
                matching["assessment"]["proofStrength"]
            );
        }
        assert_eq!(proof["albumTrackCount"], 12);
        assert!(!proof.to_string().contains("mp3-128"));
        assert!(!proof.to_string().contains("previewUrl"));
        let started = std::time::Instant::now();
        let deadline = PlaybackDeadline::after(Duration::from_secs(20));
        let source = resolve(
            &store,
            &acquisition,
            &original,
            &settings,
            cancel.clone(),
            trace.clone().into(),
            deadline,
            &[],
            false,
        )
        .await
        .unwrap();
        let resolution_ms = started.elapsed().as_millis();
        assert!((source.duration.unwrap() - 197.76).abs() < 0.01);
        let candidate = source.candidate.clone().unwrap();
        let pcm = burrata_engine::native_output::direct_pcm_experiment::collect_until(
            source.source,
            0.0,
            5.0,
            deadline.instant().into_std(),
            cancel.clone(),
        )
        .await;
        let pcm = serde_json::to_value(pcm).unwrap();
        assert_eq!(pcm["ok"], true, "{pcm}");
        assert!(pcm["decodedFrames"].as_u64().unwrap() >= 240000);
        refresh(
            &store,
            &acquisition,
            &original,
            &candidate,
            &settings,
            cancel,
            trace.into(),
            PlaybackDeadline::after(Duration::from_secs(20)),
        )
        .await
        .unwrap();
        assert_eq!(store.get_track(&original.id).unwrap().unwrap(), original);
        eprintln!(
            "{}",
            json!({"case":"nighttime-bandcamp","verificationMs":verification_ms,"foregroundResolutionMs":resolution_ms,"method":proof["method"],"albumTrackCount":proof["albumTrackCount"],"metadataFirstPlayReady":metadata_first_play_ready,"decodedFrames":pcm["decodedFrames"],"firstPcmAfterResolutionMs":pcm["firstPcmMs"],"exactRefresh":true,"savedTagsUnchanged":true})
        );
    }

    #[tokio::test]
    #[ignore = "Explicit public-network recording-specific playback qualification; local decoder only"]
    async fn live_gizzard_linked_release_resolves_and_decodes_correct_long_live_recording() {
        assert_eq!(std::env::var("BURRATA_GIZZARD_LIVE").as_deref(), Ok("1"));
        let path = std::env::var("BURRATA_GIZZARD_TRACK_FIXTURE").unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let track: Track =
            serde_json::from_value(raw["structuredContent"]["result"]["track"].clone()).unwrap();
        assert_eq!(
            track.provenance["releaseId"],
            "de4c4c4f-5605-4c94-bf2f-2c0136a96a61"
        );
        assert_eq!(track.duration_seconds, Some(470.0));
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            test_support::open_store(&directory.path().join("store.sqlite")).unwrap(),
        );
        store.cache_track(&track).unwrap();
        let connections =
            std::sync::Arc::new(crate::connections::ConnectionManager::new(store.clone()));
        let acquisition = AcquisitionManager::new_for_diagnostics(
            test_support::stub_acquisition_host(),
            store.clone(),
            connections,
        );
        let settings = Settings::default();
        let (_stop, cancel) = watch::channel(false);
        let started = std::time::Instant::now();
        let source = resolve(
            &store,
            &acquisition,
            &track,
            &settings,
            cancel.clone(),
            SourceTrace::new(None, None, None).into(),
            PlaybackDeadline::after(Duration::from_secs(20)),
            &[],
            false,
        )
        .await
        .unwrap();
        let cold_ms = started.elapsed().as_millis();
        assert_eq!(source.candidate.as_ref().unwrap().id, "bandcamp:4270074567");
        assert!((source.duration.unwrap() - 469.647).abs() < 0.025);
        let proof = store
            .get_provider_cache(CACHE, &fingerprint(&track))
            .unwrap()
            .unwrap();
        assert_eq!(proof["method"], "catalog-linked-album-v1");
        assert_eq!(proof["albumTrackCount"], 64);
        assert!(!proof.to_string().contains("mp3-128"));
        let pcm = burrata_engine::native_output::direct_pcm_experiment::collect_until(
            source.source,
            0.0,
            3.0,
            std::time::Instant::now() + Duration::from_secs(15),
            cancel.clone(),
        )
        .await;
        let pcm = serde_json::to_value(pcm).unwrap();
        assert_eq!(pcm["ok"], true, "{pcm}");
        let start = std::time::Instant::now();
        let refreshed = resolve(
            &store,
            &acquisition,
            &track,
            &settings,
            cancel,
            SourceTrace::new(None, None, None).into(),
            PlaybackDeadline::after(Duration::from_secs(20)),
            &[],
            false,
        )
        .await
        .unwrap();
        assert_eq!(refreshed.candidate.unwrap().id, "bandcamp:4270074567");
        eprintln!("Gizzard exact linked release: 64 tracks, source 4270074567, 469.647 seconds, native PCM decoded; cold {cold_ms} ms, cached {} ms",start.elapsed().as_millis());
    }
}
