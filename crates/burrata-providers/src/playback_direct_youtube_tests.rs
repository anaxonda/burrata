//! Offline wiring regressions for the experimental explicit-source opportunity.
//! Only the HTTP resolver and access worker are replaced; request budgets,
//! recording identity, cancellation and manager-owned epoch fences are real.
use super::*;
use crate::youtube_direct_experiment::{DirectFailure, DirectResolved};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn fixture() -> (
    tempfile::TempDir,
    AcquisitionManager,
    Track,
    Candidate,
    SourceTrace,
) {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::test_support::open_store(&directory.path().join("direct-wiring.sqlite")).unwrap(),
    );
    let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
    let manager = crate::acquisition::AcquisitionManager::new_for_playback_test(store, connections);
    let track = Track {
        id: "youtube:uZGRATckoBM".into(),
        provider: "youtube".into(),
        provider_id: "uZGRATckoBM".into(),
        source_url: "https://www.youtube.com/watch?v=uZGRATckoBM".into(),
        title: "Matthew".into(),
        duration_seconds: Some(228.),
        ..Track::default()
    };
    let candidate = Candidate {
        id: track.id.clone(),
        provider: "youtube".into(),
        url: track.source_url.clone(),
        title: track.title.clone(),
        duration_seconds: track.duration_seconds,
        ..Candidate::default()
    };
    let trace = SourceTrace::new(Some("native-direct-offline".into()), None, None);
    (directory, manager, track, candidate, trace)
}

fn response() -> DirectResolved {
    DirectResolved {
        source_channel_id: None,
        audio: acquisition::PreviewAudio {
            provider_session: None,
            url: "https://r1---fixture.googlevideo.com/videoplayback?sig=private-fixture".into(),
            mime_type: "audio/webm".into(),
            codec: Some("opus".into()),
            bitrate_kbps: None,
            duration_seconds: Some(228.),
            selected_format_id: Some("251".into()),
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: Some("Matthew".into()),
            resolved_provider_id: Some("uZGRATckoBM".into()),
            chapters: None,
            expected_content_length: Some(4_000_000),
            headers: vec![],
        },
        valid_until_unix_ms: chrono::Utc::now().timestamp_millis() as f64 + 120_000.,
    }
}

fn network_failure() -> DirectFailure {
    DirectFailure {
        code: "NETWORK_FAILED",
        stage: "player",
        http_status: None,
    }
}

struct Dropped(Arc<AtomicBool>);
impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn direct_wiring_success_binds_epoch_and_preserves_reduced_validation_deadline() {
    let (_directory, manager, track, candidate, trace) = fixture();
    let (_stop, cancel) = watch::channel(false);
    let deadline = PlaybackDeadline::after(Duration::from_secs(10));
    let calls = AtomicUsize::new(0);
    let audio = try_direct_youtube_explicit_with(
        &manager,
        &track,
        &candidate,
        cancel,
        &trace,
        deadline,
        |id, budget, cancel| async move {
            assert_eq!(id, "uZGRATckoBM");
            assert!((1..=2_000).contains(&budget));
            assert!(!*cancel.borrow());
            Ok(response())
        },
        |audio, cancel, validation_trace, validation_deadline| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(
                    validation_deadline.instant(),
                    deadline.instant() - Duration::from_secs(8)
                );
                assert_eq!(validation_trace.extraction_attempts_used(), 1);
                assert!(audio.provider_session.is_some());
                assert!(audio.provider_session_current());
                assert!(!*cancel.borrow());
                Ok(audio)
            }
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(trace.extraction_attempts_used(), 1);
    assert_eq!(audio.resolved_provider_id.as_deref(), Some("uZGRATckoBM"));
    assert_eq!(audio.resolved_title.as_deref(), Some("Matthew"));
    assert_eq!(audio.selected_format_id.as_deref(), Some("251"));
    assert!(audio.chapters.is_none() && audio.source_metadata.is_none());
    manager.invalidate_playback_provider_session("youtube");
    assert!(
        !audio.provider_session_current(),
        "the returned stamp belongs to the real manager"
    );
}

#[tokio::test]
async fn seek_recovery_aac_is_exact_video_bounded_and_validated_before_use() {
    let (_directory, manager, track, candidate, trace) = fixture();
    let (_stop, cancel) = watch::channel(false);
    let deadline = PlaybackDeadline::after(Duration::from_secs(20));
    let validations = AtomicUsize::new(0);
    let audio = try_direct_youtube_explicit_with_opportunity(
        &manager,
        &track,
        &candidate,
        false,
        cancel,
        &trace,
        deadline,
        direct_youtube_recovery_deadline,
        |id, budget, _| async move {
            assert_eq!(id, "uZGRATckoBM");
            let cap = 6_000.max(crate::youtube_extraction_estimate::p90().as_millis());
            assert!((1..=cap).contains(&u128::from(budget)));
            let mut resolved = response();
            resolved.audio.mime_type = "audio/mp4".into();
            resolved.audio.codec = Some("mp4a.40.2".into());
            resolved.audio.selected_format_id = Some("140".into());
            Ok(resolved)
        },
        |audio, _, _, validation_deadline| {
            validations.fetch_add(1, Ordering::SeqCst);
            async move {
                // The recovery budget is max(6 s, learned p90) from now.
                let cap = Duration::from_secs(6).max(crate::youtube_extraction_estimate::p90());
                // One second of slack for scheduling between the test's own
                // start and the recovery deadline's `now`.
                assert!(
                    validation_deadline.instant()
                        < deadline.instant() - (Duration::from_secs(19) - cap)
                );
                assert!(validation_deadline.remaining() <= cap);
                Ok(audio)
            }
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(validations.load(Ordering::SeqCst), 1);
    assert_eq!(audio.selected_format_id.as_deref(), Some("140"));
    assert!(audio.provider_session_current());
}

#[tokio::test]
async fn seek_recovery_aac_rejects_wrong_video_or_duration_before_validation() {
    for mismatch in ["id", "duration"] {
        let (_directory, manager, track, candidate, trace) = fixture();
        let (_stop, cancel) = watch::channel(false);
        let mut resolved = response();
        if mismatch == "id" {
            resolved.audio.resolved_provider_id = Some("abcdefghijk".into());
        } else {
            resolved.audio.duration_seconds = Some(240.);
        }
        let validations = AtomicUsize::new(0);
        let result = try_direct_youtube_explicit_with_opportunity(
            &manager,
            &track,
            &candidate,
            false,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            direct_youtube_recovery_deadline,
            move |_, _, _| async move { Ok(resolved) },
            |audio, _, _, _| {
                validations.fetch_add(1, Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await
        .unwrap();
        assert!(result.is_none(), "{mismatch}");
        assert_eq!(validations.load(Ordering::SeqCst), 0, "{mismatch}");
    }
}

#[tokio::test]
async fn seek_recovery_aac_keeps_provider_session_change_terminal() {
    let (_directory, manager, track, candidate, trace) = fixture();
    let (_stop, cancel) = watch::channel(false);
    let reset = manager.clone();
    let result = try_direct_youtube_explicit_with_opportunity(
        &manager,
        &track,
        &candidate,
        false,
        cancel,
        &trace,
        PlaybackDeadline::after(Duration::from_secs(20)),
        direct_youtube_recovery_deadline,
        |_, _, _| async { Ok(response()) },
        move |audio, _, _, _| async move {
            reset.invalidate_playback_provider_session("youtube");
            Ok(audio)
        },
    )
    .await;
    assert_eq!(
        result.unwrap_err(),
        "Audio source provider session changed during resolution"
    );
}

#[tokio::test]
async fn direct_wiring_failure_leaves_exactly_one_shared_fallback_attempt() {
    let (_directory, manager, track, candidate, trace) = fixture();
    let (_stop, cancel) = watch::channel(false);
    let calls = AtomicUsize::new(0);
    let result = try_direct_youtube_explicit_with(
        &manager,
        &track,
        &candidate,
        cancel.clone(),
        &trace,
        PlaybackDeadline::after(Duration::from_secs(20)),
        |_, _, _| async { Err(network_failure()) },
        |audio, _, _, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok(audio) }
        },
    )
    .await
    .unwrap();
    assert!(
        result.is_none(),
        "a source failure permits the ordinary fallback"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // A direct miss launched no extractor, so both ordinary extractions
    // (the same upload and another upload) remain available.
    assert_eq!(trace.extraction_attempts_used(), 0);
    // Direct runs once per request: a second miss cannot spend again.
    let calls_before = calls.load(Ordering::SeqCst);
    let second_resolves = AtomicUsize::new(0);
    let second = try_direct_youtube_explicit_with(
        &manager,
        &track,
        &candidate,
        cancel.clone(),
        &trace,
        PlaybackDeadline::after(Duration::from_secs(20)),
        |_, _, _| {
            second_resolves.fetch_add(1, Ordering::SeqCst);
            async { Err(network_failure()) }
        },
        |audio, _, _, _| async { Ok(audio) },
    )
    .await
    .unwrap();
    assert!(second.is_none());
    assert_eq!(
        second_resolves.load(Ordering::SeqCst),
        0,
        "direct is tried once"
    );
    assert_eq!(calls.load(Ordering::SeqCst), calls_before);
    assert_eq!(
        trace.extraction_attempts_used(),
        0,
        "a second direct miss spends nothing"
    );
    let traced = trace.clone().with_event_provider("youtube");
    assert!(traced.try_spend_extraction());
    assert!(traced.try_spend_extraction());
    assert!(
        !trace.try_spend_extraction(),
        "two ordinary extractions exhaust the request budget"
    );
}

#[tokio::test]
async fn direct_wiring_identity_rejection_never_enters_access_validation() {
    let (_directory, manager, track, candidate, trace) = fixture();
    for mismatch in ["id", "title", "duration", "missing_title"] {
        let (_stop, cancel) = watch::channel(false);
        let mut resolved = response();
        match mismatch {
            "id" => resolved.audio.resolved_provider_id = Some("abcdefghijk".into()),
            "title" => resolved.audio.resolved_title = Some("Another recording".into()),
            "duration" => resolved.audio.duration_seconds = Some(240.),
            _ => resolved.audio.resolved_title = None,
        }
        let calls = AtomicUsize::new(0);
        let attempt_trace = SourceTrace::new(trace.native_operation_id.clone(), None, None);
        let result = try_direct_youtube_explicit_with(
            &manager,
            &track,
            &candidate,
            cancel,
            &attempt_trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            |_, _, _| async move { Ok(resolved) },
            |audio, _, _, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await
        .unwrap();
        assert!(result.is_none(), "{mismatch}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{mismatch}");
        assert_eq!(attempt_trace.extraction_attempts_used(), 0);
    }
}

#[tokio::test]
async fn direct_wiring_cancellation_drops_held_worker_or_validator_without_fallback() {
    for hold_resolver in [true, false] {
        let (_directory, manager, track, candidate, trace) = fixture();
        let (stop, cancel) = watch::channel(false);
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered = Arc::new(std::sync::Mutex::new(Some(entered_tx)));
        let dropped = Arc::new(AtomicBool::new(false));
        let resolve_entered = entered.clone();
        let resolve_dropped = dropped.clone();
        let validate_dropped = dropped.clone();
        let work = try_direct_youtube_explicit_with(
            &manager,
            &track,
            &candidate,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move {
                if hold_resolver {
                    let _guard = Dropped(resolve_dropped);
                    resolve_entered
                        .lock()
                        .unwrap()
                        .take()
                        .unwrap()
                        .send(())
                        .unwrap();
                    std::future::pending().await
                } else {
                    Ok(response())
                }
            },
            move |_, _, _, _| async move {
                assert!(
                    !hold_resolver,
                    "a held resolver cannot reach access validation"
                );
                let _guard = Dropped(validate_dropped);
                entered.lock().unwrap().take().unwrap().send(()).unwrap();
                std::future::pending().await
            },
        );
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(work, async {
                entered_rx.await.unwrap();
                stop.send_replace(true);
            })
        })
        .await
        .expect("cancellation did not interrupt the held opportunity");
        assert_eq!(result.unwrap_err(), "Cancelled");
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(trace.extraction_attempts_used(), 1);
    }
}

#[tokio::test]
async fn direct_wiring_epoch_reset_during_worker_is_terminal_even_if_worker_fails() {
    for worker_succeeds in [true, false] {
        let (_directory, manager, track, candidate, trace) = fixture();
        let (_stop, cancel) = watch::channel(false);
        let reset = manager.clone();
        let calls = AtomicUsize::new(0);
        let result = try_direct_youtube_explicit_with(
            &manager,
            &track,
            &candidate,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move {
                reset.invalidate_playback_provider_session("youtube");
                if worker_succeeds {
                    Ok(response())
                } else {
                    Err(network_failure())
                }
            },
            |audio, _, _, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await;
        assert_eq!(
            result.unwrap_err(),
            "Audio source provider session changed during resolution"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(trace.extraction_attempts_used(), 1);
    }
}

#[tokio::test]
async fn direct_wiring_epoch_reset_during_validator_is_terminal_even_if_validator_fails() {
    for validation_succeeds in [true, false] {
        let (_directory, manager, track, candidate, trace) = fixture();
        let (_stop, cancel) = watch::channel(false);
        let reset = manager.clone();
        let result = try_direct_youtube_explicit_with(
            &manager,
            &track,
            &candidate,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            |_, _, _| async { Ok(response()) },
            move |audio, _, _, _| async move {
                assert!(audio.provider_session_current());
                reset.invalidate_playback_provider_session("youtube");
                if validation_succeeds {
                    Ok(audio)
                } else {
                    Err("Access check failed".into())
                }
            },
        )
        .await;
        assert_eq!(
            result.unwrap_err(),
            "Audio source provider session changed during resolution"
        );
        assert_eq!(trace.extraction_attempts_used(), 1);
    }
}

#[tokio::test]
async fn direct_wiring_resolver_and_validation_timeouts_preserve_fallback_reserve() {
    for hold_resolver in [true, false] {
        let (_directory, manager, track, candidate, trace) = fixture();
        let (_stop, cancel) = watch::channel(false);
        let dropped = Arc::new(AtomicBool::new(false));
        let resolve_dropped = dropped.clone();
        let validate_dropped = dropped.clone();
        let deadline = PlaybackDeadline::after(Duration::from_millis(8_500));
        let work = try_direct_youtube_explicit_with(
            &manager,
            &track,
            &candidate,
            cancel,
            &trace,
            deadline,
            move |_, _, _| async move {
                if hold_resolver {
                    let _guard = Dropped(resolve_dropped);
                    std::future::pending().await
                } else {
                    Ok(response())
                }
            },
            move |_, _, _, validation_deadline| async move {
                assert!(!hold_resolver);
                assert_eq!(
                    validation_deadline.instant(),
                    deadline.instant() - Duration::from_secs(8)
                );
                let _guard = Dropped(validate_dropped);
                std::future::pending().await
            },
        );
        let result = tokio::time::timeout(Duration::from_secs(2), work)
            .await
            .expect("opportunity extended beyond its reduced deadline")
            .unwrap();
        assert!(result.is_none());
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(trace.extraction_attempts_used(), 0);
        assert!(deadline.remaining() > Duration::from_secs(7));
    }
}

fn parsed_artist_caption_fixture() -> (
    tempfile::TempDir,
    AcquisitionManager,
    Track,
    Candidate,
    SourceTrace,
) {
    let (directory, manager, mut track, _, trace) = fixture();
    track.id = "youtube:E5tcWnrhMCY".into();
    track.provider_id = "E5tcWnrhMCY".into();
    track.source_url = "https://www.youtube.com/watch?v=E5tcWnrhMCY".into();
    track.title = "Introducing  -1997  -FULL ALBUM".into();
    track.artist = "Rubén González".into();
    track.duration_seconds = Some(3377.);
    track.provenance = json!({"sourceKind":"audioSearch","artistSource":"inferred_from_title"});
    let candidate = linked_candidate(&track).expect("exact source remains linked");
    (directory, manager, track, candidate, trace)
}

#[tokio::test]
async fn parsed_artist_caption_reaches_validation_for_the_exact_video() {
    let (_directory, manager, track, candidate, trace) = parsed_artist_caption_fixture();
    let (_stop, cancel) = watch::channel(false);
    let mut resolved = response();
    resolved.audio.resolved_provider_id = Some(track.provider_id.clone());
    resolved.audio.duration_seconds = track.duration_seconds;
    resolved.audio.resolved_title =
        Some("Rubén González -   Introducing  -1997  -FULL ALBUM".into());
    let validations = AtomicUsize::new(0);
    let audio = try_direct_youtube_explicit_with(
        &manager,
        &track,
        &candidate,
        cancel,
        &trace,
        PlaybackDeadline::after(Duration::from_secs(20)),
        move |id, _, _| async move {
            assert_eq!(id, "E5tcWnrhMCY");
            Ok(resolved)
        },
        |audio, _, _, _| {
            validations.fetch_add(1, Ordering::SeqCst);
            async { Ok(audio) }
        },
    )
    .await
    .unwrap()
    .expect("parsed artist/title must keep the direct source");
    assert_eq!(validations.load(Ordering::SeqCst), 1);
    assert_eq!(audio.resolved_provider_id.as_deref(), Some("E5tcWnrhMCY"));
    assert_eq!(
        audio.resolved_title.as_deref(),
        Some("Rubén González -   Introducing  -1997  -FULL ALBUM")
    );
    assert!(audio.provider_session_current());
}

#[tokio::test]
async fn parsed_artist_caption_rejects_changed_recording_before_access_validation() {
    for mismatch in ["title", "artist", "version", "video", "duration"] {
        let (_directory, manager, track, candidate, trace) = parsed_artist_caption_fixture();
        let (_stop, cancel) = watch::channel(false);
        let mut resolved = response();
        resolved.audio.resolved_provider_id = Some(track.provider_id.clone());
        resolved.audio.duration_seconds = track.duration_seconds;
        resolved.audio.resolved_title = Some(match mismatch {
            "title" => "Rubén González - Different album".into(),
            "artist" => "Different Artist - Introducing -1997 -FULL ALBUM".into(),
            "version" => "Rubén González - Introducing -1997 -FULL ALBUM (Live)".into(),
            _ => "Rubén González - Introducing -1997 -FULL ALBUM".into(),
        });
        if mismatch == "video" {
            resolved.audio.resolved_provider_id = Some("abcdefghijk".into());
        }
        if mismatch == "duration" {
            resolved.audio.duration_seconds = Some(3300.);
        }
        let validations = AtomicUsize::new(0);
        let result = try_direct_youtube_explicit_with(
            &manager,
            &track,
            &candidate,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            move |_, _, _| async move { Ok(resolved) },
            |audio, _, _, _| {
                validations.fetch_add(1, Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await
        .unwrap();
        assert!(result.is_none(), "{mismatch}");
        assert_eq!(validations.load(Ordering::SeqCst), 0, "{mismatch}");
    }
}

#[test]
fn explicit_caption_matching_keeps_song_album_and_live_set_annotations() {
    for (artist, title, caption) in [
        (
            "Fruit Bats",
            "Humbug Mountain Song",
            "Fruit Bats - Humbug Mountain Song",
        ),
        (
            "Rubén González",
            "Introducing -1997 -FULL ALBUM",
            "Rubén González - Introducing -1997 -FULL ALBUM",
        ),
        (
            "DJ Fixture",
            "Live at the Festival 2026 (Full Set)",
            "DJ Fixture - Live at the Festival 2026 (Full Set)",
        ),
    ] {
        let track = Track {
            artist: artist.into(),
            title: title.into(),
            ..Track::default()
        };
        let candidate = Candidate {
            title: title.into(),
            ..Candidate::default()
        };
        assert!(explicit_youtube_title_matches(&track, &candidate, caption));
        assert!(explicit_youtube_title_matches(&track, &candidate, title));
        assert!(!explicit_youtube_title_matches(
            &track,
            &candidate,
            &format!("{caption} (Remix)")
        ));
        assert!(!explicit_youtube_title_matches(
            &track,
            &candidate,
            &format!("Other artist - {title}")
        ));
        assert!(!explicit_youtube_title_matches(
            &track,
            &candidate,
            &format!("{artist} - Other recording")
        ));
    }
    let track = Track {
        artist: "DJ Fixture".into(),
        title: "Live at the Festival 2026 (Full Set)".into(),
        ..Track::default()
    };
    let candidate = Candidate {
        title: track.title.clone(),
        ..Candidate::default()
    };
    assert!(!explicit_youtube_title_matches(
        &track,
        &candidate,
        "DJ Fixture - Live at the Festival 2025 (Full Set)"
    ));
    assert!(!explicit_youtube_title_matches(
        &track,
        &candidate,
        "DJ Fixture - Live at the Festival 2026"
    ));
}

#[tokio::test]
async fn pinned_exact_video_uses_provider_identity_after_caption_edits() {
    for title in [
        "Renamed song",
        "Introducing (Full Album)",
        "Arbitrary festival set",
    ] {
        let (_directory, manager, mut track, mut candidate, trace) =
            parsed_artist_caption_fixture();
        track.title = title.into();
        candidate.title = title.into();
        let (_stop, cancel) = watch::channel(false);
        let mut resolved = response();
        resolved.audio.resolved_provider_id = Some(track.provider_id.clone());
        resolved.audio.duration_seconds = track.duration_seconds;
        resolved.audio.resolved_title =
            Some("Fresh provider caption, unchanged selected video".into());
        let calls = AtomicUsize::new(0);
        let result = try_direct_youtube_explicit_with_opportunity(
            &manager,
            &track,
            &candidate,
            true,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            direct_youtube_opportunity_deadline,
            move |_, _, _| async move { Ok(resolved) },
            |audio, _, _, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await
        .unwrap()
        .expect("pinned exact video survives display caption edits");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(result.resolved_provider_id.as_deref(), Some("E5tcWnrhMCY"));
    }
}

#[tokio::test]
async fn pinned_caption_changes_do_not_relax_video_url_duration_or_presence_checks() {
    for mismatch in [
        "video",
        "track_id",
        "track_url",
        "candidate_url",
        "provider",
        "duration",
        "missing_title",
        "version",
    ] {
        let (_directory, manager, mut track, mut candidate, trace) =
            parsed_artist_caption_fixture();
        let (_stop, cancel) = watch::channel(false);
        let mut resolved = response();
        resolved.audio.resolved_provider_id = Some(track.provider_id.clone());
        resolved.audio.duration_seconds = track.duration_seconds;
        resolved.audio.resolved_title = Some("Changed provider caption".into());
        match mismatch {
            "video" => resolved.audio.resolved_provider_id = Some("abcdefghijk".into()),
            "track_id" => track.provider_id = "abcdefghijk".into(),
            "track_url" => track.source_url = "https://www.youtube.com/watch?v=abcdefghijk".into(),
            "candidate_url" => candidate.url = "https://www.youtube.com/watch?v=abcdefghijk".into(),
            "provider" => track.provider = "spotify".into(),
            "duration" => resolved.audio.duration_seconds = Some(3300.),
            "missing_title" => resolved.audio.resolved_title = Some("  ".into()),
            _ => track.version = Some("Live".into()),
        }
        let calls = AtomicUsize::new(0);
        let result = try_direct_youtube_explicit_with_opportunity(
            &manager,
            &track,
            &candidate,
            true,
            cancel,
            &trace,
            PlaybackDeadline::after(Duration::from_secs(20)),
            direct_youtube_opportunity_deadline,
            move |_, _, _| async move { Ok(resolved) },
            |audio, _, _, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await
        .unwrap();
        assert!(result.is_none(), "{mismatch}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{mismatch}");
    }
}

fn youtube_music_album_row() -> (Track, Candidate) {
    let (_directory, _manager, mut track, mut candidate, _trace) = fixture();
    track.title = "Hussle & Motivate".into();
    track.artist = "Nipsey Hussle".into();
    track.duration_seconds = Some(259.);
    track.provenance = json!({"catalogProvider":"youtube-music","albumBrowseId":"MPREb_fixture"});
    candidate.title = track.title.clone();
    candidate.duration_seconds = track.duration_seconds;
    (track, candidate)
}

#[test]
fn known_youtube_music_video_id_is_a_direct_own_source_for_next_preparation() {
    let (track, _) = youtube_music_album_row();
    assert!(known_direct_youtube_source(&track));
    // Identity-less rows and local files keep the search/identity gate.
    let mut spotify = track.clone();
    spotify.id = "spotify:abc".into();
    spotify.provider = "spotify".into();
    spotify.provider_id = "abc".into();
    spotify.source_url = String::new();
    assert!(!known_direct_youtube_source(&spotify));
    let mut local = track.clone();
    local.local_path = Some("/music/a.flac".into());
    assert!(!known_direct_youtube_source(&local));
    // Scheduled preparation gets the same bounded direct opportunity as a live start.
    let started = tokio::time::Instant::now();
    let handoff = started + Duration::from_secs(40);
    let scheduled = SourceTrace::new(Some("preparation:fixture".into()), None, None)
        .with_preload_resolution(PreloadResolution::Scheduled { handoff });
    assert!(
        explicit_youtube_direct_opportunity(&scheduled, PlaybackDeadline::at(handoff), true)
            .is_some()
    );
}

#[tokio::test]
async fn next_preparation_direct_path_applies_the_long_video_rule_without_search() {
    for (fresh, accepted) in [(259., true), (275., true), (469., false)] {
        let (track, candidate) = youtube_music_album_row();
        let (_directory, manager, _, _, _) = fixture();
        let started = tokio::time::Instant::now();
        let handoff = started + Duration::from_secs(40);
        let trace = SourceTrace::new(Some("preparation:fixture".into()), None, None)
            .with_preload_resolution(PreloadResolution::Scheduled { handoff });
        let (_stop, cancel) = watch::channel(false);
        let mut resolved = response();
        resolved.audio.duration_seconds = Some(fresh);
        resolved.audio.resolved_title = Some("Nipsey Hussle - Hussle & Motivate".into());
        let validated = AtomicUsize::new(0);
        let result = try_direct_youtube_explicit_with_opportunity(
            &manager,
            &track,
            &candidate,
            true,
            cancel,
            &trace,
            PlaybackDeadline::at(handoff),
            direct_youtube_opportunity_deadline,
            move |_, _, _| async move { Ok(resolved) },
            |audio, _, _, _| {
                validated.fetch_add(1, Ordering::SeqCst);
                async { Ok(audio) }
            },
        )
        .await
        .unwrap();
        assert_eq!(result.is_some(), accepted, "fresh {fresh}");
        assert_eq!(
            trace.overlong_pinned_rejected.load(Ordering::Relaxed),
            !accepted
        );
    }
}

fn own_youtube_row(id: &str, title: &str) -> (Track, Candidate) {
    let (_directory, _manager, mut track, mut candidate, _trace) = fixture();
    track.id = format!("youtube:{id}");
    track.provider_id = id.into();
    track.source_url = format!("https://www.youtube.com/watch?v={id}");
    track.title = title.into();
    candidate.id = track.id.clone();
    candidate.url = track.source_url.clone();
    candidate.title = title.into();
    (track, candidate)
}

/// Gapless handoff between two consecutive rows that each carry their own
/// YouTube video: the engine skips the search warm-up for the next row
/// (`known_direct_youtube_source`) and prepares exactly that video through the
/// direct path, with no search or other transport involved.
#[tokio::test]
async fn consecutive_own_youtube_rows_prepare_the_next_one_directly_without_search() {
    let (current, _) = own_youtube_row("aaaaaaaaaaa", "How Insensitive");
    let (next, next_candidate) = own_youtube_row("bbbbbbbbbbb", "Fly Me To The Moon");
    assert!(known_direct_youtube_source(&current));
    assert!(
        known_direct_youtube_source(&next),
        "the next row needs no search or identity warm-up"
    );
    let (_directory, manager, _, _, _) = fixture();
    let handoff = tokio::time::Instant::now() + Duration::from_secs(40);
    let trace = SourceTrace::new(Some("preparation:fixture".into()), None, None)
        .with_preload_resolution(PreloadResolution::Scheduled { handoff });
    let (_stop, cancel) = watch::channel(false);
    let mut resolved = response();
    resolved.audio.resolved_provider_id = Some("bbbbbbbbbbb".into());
    resolved.audio.resolved_title = Some("Fly Me To The Moon".into());
    resolved.audio.duration_seconds = next.duration_seconds;
    let requested = std::sync::Mutex::new(Vec::<String>::new());
    let requested = &requested;
    let prepared = try_direct_youtube_explicit_with_opportunity(
        &manager,
        &next,
        &next_candidate,
        true,
        cancel,
        &trace,
        PlaybackDeadline::at(handoff),
        direct_youtube_opportunity_deadline,
        move |video, _, _| async move {
            requested.lock().unwrap().push(video);
            Ok(resolved)
        },
        |audio, _, _, _| async { Ok(audio) },
    )
    .await
    .unwrap()
    .expect("the next row is prepared through the direct path");
    assert_eq!(requested.lock().unwrap().len(), 1);
    assert!(requested.lock().unwrap()[0].contains("bbbbbbbbbbb"));
    // This is the source the handoff plays: the next row's own video.
    assert_eq!(
        prepared.resolved_provider_id.as_deref(),
        Some("bbbbbbbbbbb")
    );
}
