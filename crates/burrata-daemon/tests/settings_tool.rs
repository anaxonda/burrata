//! `update_settings` over the daemon's automation endpoint: partial patch,
//! dry run without writes, unknown keys, audit and the settings-changed event.
use burrata_daemon::{start, DaemonConfig};
use burrata_service::events::{BusMessage, NameFilter};
use serde_json::{json, Value};
use std::time::Duration;

async fn call(base: &str, token: &str, arguments: Value) -> Value {
    reqwest::Client::new()
        .post(format!("{base}/v1/call"))
        .bearer_auth(token)
        .json(&json!({"name":"update_settings","arguments":arguments}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn update_settings_patches_validates_and_announces() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let base = format!("http://{}", daemon.addr);
    let token = daemon.tokens.full.clone();
    let store = daemon.service.ctx.store.clone();
    // The user's own manage switch is a separate, local gate.
    store
        .set_json_preference(
            burrata_daemon::service::PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    let mut events = daemon.bus.subscribe(
        Some(daemon.bus.last_seq()),
        NameFilter::parse(Some("settings-changed")),
    );
    let before = store.settings().unwrap();

    // Dry run reports the diff and writes nothing.
    let dry = call(
        &base,
        &token,
        json!({"settings":{"playbackStartupTimeoutSeconds":45,"theme":"light"},"dryRun":true}),
    )
    .await;
    assert_eq!(dry["isError"], false, "{dry}");
    let planned = &dry["structuredContent"]["result"]["planned"];
    assert_eq!(dry["structuredContent"]["result"]["dryRun"], true);
    assert_eq!(planned["changed"], true);
    assert!(planned["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["key"] == "playbackStartupTimeoutSeconds" && c["to"] == 45));
    let unchanged = store.settings().unwrap();
    assert_eq!(
        unchanged.playback_startup_timeout_seconds,
        before.playback_startup_timeout_seconds
    );
    assert_eq!(unchanged.theme, before.theme);

    // The same validation as the Settings page: 25 is not an allowed timeout.
    let bad = call(
        &base,
        &token,
        json!({"settings":{"playbackStartupTimeoutSeconds":25}}),
    )
    .await;
    assert_eq!(bad["isError"], true);
    assert!(bad.to_string().contains("20, 30 or 45"), "{bad}");

    // Unknown keys name the allowed ones.
    let unknown = call(&base, &token, json!({"settings":{"nope":1}})).await;
    assert_eq!(unknown["isError"], true);
    assert!(unknown.to_string().contains("Allowed keys"), "{unknown}");
    assert_eq!(store.settings().unwrap().theme, before.theme);

    // Nothing was emitted so far.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), events.next())
            .await
            .is_err(),
        "failed and dry-run calls must not emit"
    );

    // A real change persists, leaves other fields alone and emits the event.
    let applied = call(
        &base,
        &token,
        json!({"settings":{"playbackStartupTimeoutSeconds":45,"theme":"light"}}),
    )
    .await;
    assert_eq!(applied["isError"], false, "{applied}");
    let after = store.settings().unwrap();
    assert_eq!(after.playback_startup_timeout_seconds, 45);
    assert_eq!(after.theme, "light");
    assert_eq!(after.music_directory, before.music_directory);
    let message = tokio::time::timeout(Duration::from_secs(5), events.next())
        .await
        .expect("settings-changed within 5 s")
        .expect("subscription open");
    match message {
        BusMessage::Event(event) => {
            assert_eq!(event.name, "settings-changed");
            assert_eq!(
                event.payload["keys"],
                json!(["playbackStartupTimeoutSeconds", "theme"])
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    // The read-only credential cannot change settings.
    let denied = call(
        &base,
        &daemon.tokens.read_only.clone(),
        json!({"settings":{"theme":"dark"}}),
    )
    .await;
    assert_eq!(denied["isError"], true);
    assert_eq!(store.settings().unwrap().theme, "light");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn update_settings_covers_the_preferences_the_settings_page_saves_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let base = format!("http://{}", daemon.addr);
    let token = daemon.tokens.full.clone();
    let store = daemon.service.ctx.store.clone();
    store
        .set_json_preference(
            burrata_daemon::service::PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    let playlist = store.create_collection("Gym").unwrap();
    let other = store.create_collection("Chill").unwrap();

    // Dry run previews every key and writes nothing.
    let patch = json!({
        "radioRecognitionEnabled": false,
        "includeRadioSongsInHistory": false,
        "loudness": {"mode": "track", "targetLufs": -16.0},
        "favoritesPlaylistId": playlist.id,
        "playlistShortcuts": {"1": playlist.id, "2": other.id},
        "playlistShortcutBindings": {"3": "Ctrl+Shift+3"},
        "autotagEnabled": false,
        "autotagShazamFallback": false,
    });
    let dry = call(&base, &token, json!({"settings":patch,"dryRun":true})).await;
    assert_eq!(dry["isError"], false, "{dry}");
    let keys: Vec<String> = dry["structuredContent"]["result"]["planned"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["key"].as_str().unwrap().to_owned())
        .collect();
    for key in [
        "radioRecognitionEnabled",
        "includeRadioSongsInHistory",
        "loudness",
        "favoritesPlaylistId",
        "playlistShortcuts",
        "playlistShortcutBindings",
        "autotagEnabled",
        "autotagShazamFallback",
    ] {
        assert!(
            keys.contains(&key.to_owned()),
            "{key} missing from {keys:?}"
        );
    }
    assert!(store
        .get_json_preference("radioRecognitionEnabled.v1")
        .unwrap()
        .is_none());

    let applied = call(&base, &token, json!({"settings":patch})).await;
    assert_eq!(applied["isError"], false, "{applied}");
    assert_eq!(
        store
            .get_json_preference("radioRecognitionEnabled.v1")
            .unwrap(),
        Some(json!(false))
    );
    assert!(!burrata_engine::playback_history::include_radio_songs_in_history(&store).unwrap());
    let loudness = burrata_engine::loudness_manager::load_settings(&store).unwrap();
    assert_eq!(loudness.target_lufs, -16.0);
    assert_eq!(
        serde_json::to_value(&loudness).unwrap()["mode"],
        json!("track")
    );
    let preferences = burrata_providers::playlist_preferences::load(&store).unwrap();
    assert_eq!(preferences.favorites_playlist_id, playlist.id);
    assert_eq!(
        preferences.shortcuts[0].as_deref(),
        Some(playlist.id.as_str())
    );
    assert_eq!(preferences.shortcuts[1].as_deref(), Some(other.id.as_str()));
    assert_eq!(preferences.shortcut_bindings[2], "Ctrl+Shift+3");
    let tagger = daemon
        .service
        .ctx
        .autotag
        .as_ref()
        .unwrap()
        .settings()
        .unwrap();
    assert_eq!(tagger["enabled"], false);
    assert_eq!(tagger["shazamFallback"], false);

    // Repeating the patch is a no-op.
    let again = call(&base, &token, json!({"settings":patch})).await;
    assert_eq!(again["structuredContent"]["result"]["changed"], false);

    // Bad values are rejected without partial writes.
    for bad in [
        json!({"radioRecognitionEnabled": "yes"}),
        json!({"loudness": {"bogus": 1}}),
        json!({"loudness": {"targetLufs": 40.0}}),
        json!({"playlistShortcuts": {"10": null}}),
        json!({"playlistShortcutBindings": {"1": 5}}),
        json!({"favoritesPlaylistId": ""}),
    ] {
        let rejected = call(&base, &token, json!({"settings":bad})).await;
        assert_eq!(rejected["isError"], true, "{bad}: {rejected}");
    }
    // The error for an unknown key lists the preference keys too.
    let unknown = call(&base, &token, json!({"settings":{"nope":1}})).await;
    assert!(unknown["structuredContent"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("playlistShortcuts"));
    daemon.shutdown().await;
}
