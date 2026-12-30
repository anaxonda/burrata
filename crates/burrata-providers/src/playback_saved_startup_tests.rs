use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

#[tokio::test]
async fn stale_saved_mapping_allows_one_fresh_lookup_without_rewriting_the_recording() {
    let workspace = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::test_support::open_store(&workspace.path().join("saved-startup.sqlite")).unwrap(),
    );
    let connections = Arc::new(crate::connections::ConnectionManager::new(store.clone()));
    let acquisition =
        crate::acquisition::AcquisitionManager::new_for_playback_test(store.clone(), connections);
    let track = Track {
        id: "fixture:saved-recording".into(),
        provider: "fixture".into(),
        provider_id: "saved-recording".into(),
        title: "Fixture Recording".into(),
        artist: "Fixture Artist".into(),
        duration_seconds: Some(240.0),
        ..Track::default()
    };
    store.save_track(&track).unwrap();
    let saved = store.get_track(&track.id).unwrap().unwrap();

    let extractor = workspace.path().join("fake-yt-dlp");
    let stale_url = "https://soundcloud.com/fixture/111";
    let fresh_url = "https://soundcloud.com/fixture/222";
    let search = json!({"entries":[
        {"id":"111","title":track.title,"artist":track.artist,"uploader":track.artist,
         "duration":240,"webpage_url":stale_url},
        {"id":"222","title":track.title,"artist":track.artist,"uploader":track.artist,
         "duration":240,"webpage_url":fresh_url}
    ]});
    let extraction = |id, title| {
        json!({
            "id":id,"title":title,"track":title,"artist":track.artist,"artists":[track.artist],
            "uploader":track.artist,"duration":240,"url":"https://cf-media.sndcdn.com/fixture.m4a",
            "acodec":"aac","vcodec":"none","protocol":"https","ext":"m4a"
        })
    };
    crate::test_script::write(
        &extractor,
        format!(
            r#"#!/bin/sh
for arg do last=$arg; done
case "$last" in
    scsearch*) printf '%s\n' '{search}' ;;
    {stale_url}) printf '%s\n' '{}' ;;
    {fresh_url}) printf '%s\n' '{}' ;;
    *) exit 1 ;;
esac
"#,
            extraction("111", "A Different Recording"),
            extraction("222", "Fixture Recording"),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&extractor, std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings = Settings {
        yt_dlp_path: extractor.to_string_lossy().into_owned(),
        preferred_streaming_source: "soundcloud".into(),
        streaming_fallback_enabled: false,
        matching_level: crate::recording_match::MatchLevel::Balanced,
        ..Settings::default()
    };
    let fingerprint = policy_matching::request_fingerprint_with_options(
        &saved,
        settings.matching_level,
        settings.flexible_matching,
    )
    .unwrap();
    store
        .save_verified_playback_source(&saved.id, &fingerprint, "soundcloud", "111", stale_url)
        .unwrap();

    let (stop, cancel) = watch::channel(false);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let trace = SourceTrace::new(Some("native-saved-startup-fixture".into()), None, None)
        .with_test_sink(Arc::new(move |event| {
            if event["phase"] == "full_identity_check" && event["details"]["ok"] == true {
                // The replacement is verified as a recording, but access
                // still needs validation before its mapping can be persisted.
                stop.send_replace(true);
            }
            sink.lock().unwrap().push(event);
        }));
    let deadline = PlaybackDeadline::after(Duration::from_secs(8));
    let result = crate::acquisition::with_playback_test_public_addresses(within_shared_deadline(
        deadline,
        Box::pin(resolve_serial(
            &store,
            &acquisition,
            &saved,
            None,
            cancel,
            settings,
            &trace,
            &[],
            deadline,
            2,
            &AliasResolutionPass::default(),
        )),
    ))
    .await;
    let events = events.lock().unwrap();
    let phases = events
        .iter()
        .map(|event| &event["phase"])
        .collect::<Vec<_>>();
    assert_eq!(result.err().as_deref(), Some("Cancelled"), "{phases:?}");
    assert!(events.iter().any(|event| {
        event["phase"] == "mapping_identity_check" && event["details"]["ok"] == false
    }));
    for phase in ["search_start", "full_identity_check"] {
        assert_eq!(
            events
                .iter()
                .filter(|event| event["phase"] == phase)
                .count(),
            1,
            "{phase}"
        );
    }
    assert_eq!(trace.extraction_attempts_used(), 2);
    assert!(store
        .verified_playback_source(&saved.id, &fingerprint, "soundcloud")
        .unwrap()
        .is_none());
    assert_eq!(
        serde_json::to_value(store.get_track(&saved.id).unwrap().unwrap()).unwrap(),
        serde_json::to_value(saved).unwrap(),
    );
}
