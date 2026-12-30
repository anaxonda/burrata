//! Web player parity (item 74): the tools the browser UI needs that the
//! registry lacked, and the lyrics tools' `visibleTrack` argument. A web
//! client plays in the browser, so the server has nothing playing.
use burrata_core::models::Track;
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};

struct Harness {
    _dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

impl Harness {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.use_memory_credentials();
        config.start_playback = false;
        let daemon = start(config).await.unwrap();
        daemon
            .service
            .ctx
            .store
            .set_json_preference(
                PERMISSIONS_KEY,
                &json!({"read":true,"control":true,"manage":true}),
            )
            .unwrap();
        let base = format!("http://{}", daemon.addr);
        Self {
            _dir: dir,
            daemon,
            client: reqwest::Client::new(),
            base,
        }
    }

    fn save_track(&self, id: &str) -> Track {
        let track = Track {
            id: format!("youtube:{id}vid"),
            provider: "youtube".into(),
            provider_id: format!("{id}vid"),
            source_url: format!("https://example.test/{id}"),
            title: format!("Song {id}"),
            artist: "Fixture Artist".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        };
        self.daemon.service.ctx.store.save_track(&track).unwrap();
        track
    }

    async fn call_with(&self, token: &str, name: &str, arguments: Value) -> Result<Value, String> {
        let response = self
            .client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&json!({"name":name,"arguments":arguments}))
            .send()
            .await
            .unwrap();
        let body: Value = response.json().await.unwrap();
        if body["isError"] == json!(true) {
            Err(body["structuredContent"]["error"]["code"]
                .as_str()
                .unwrap()
                .to_owned())
        } else {
            Ok(body["structuredContent"]["result"].clone())
        }
    }

    async fn full(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_with(&token, name, arguments).await
    }

    async fn read_only(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.read_only.clone();
        self.call_with(&token, name, arguments).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn album_note_summaries_report_per_album_and_validate() {
    let h = Harness::start().await;
    let result = h
        .read_only(
            "notes_album_summaries",
            json!({"albums":[{"artist":"Band","album":"Record"},{"artist":"Other","album":"Thing"}]}),
        )
        .await
        .unwrap();
    assert_eq!(result.as_array().unwrap().len(), 2, "{result}");
    assert_eq!(
        h.full("notes_album_summaries", json!({}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn library_membership_lists_only_saved_tracks() {
    let h = Harness::start().await;
    let saved = h.save_track("saved");
    // A catalog track that is only cached (a search result) is not in the library.
    let other = Track {
        id: "youtube:othervid".into(),
        provider: "youtube".into(),
        provider_id: "othervid".into(),
        title: "Other".into(),
        artist: "Fixture Artist".into(),
        ..Default::default()
    };
    h.daemon.service.ctx.store.cache_track(&other).unwrap();
    let found = h
        .read_only(
            "get_library_track_membership",
            json!({"tracks":[saved, other]}),
        )
        .await
        .unwrap();
    assert_eq!(found, json!([saved.id]));
    assert_eq!(
        h.full("get_library_track_membership", json!({"tracks":"x"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn append_playlist_entries_allows_repeats_and_is_a_control_tool() {
    let h = Harness::start().await;
    let track = h.save_track("loop");
    let playlist = h
        .full("create_playlist", json!({"name":"Loops"}))
        .await
        .unwrap();
    let id = playlist["playlistId"].as_str().unwrap().to_owned();
    // The read-only token cannot write.
    assert_eq!(
        h.read_only(
            "append_playlist_entries",
            json!({"playlistId":id,"trackIds":[track.id]})
        )
        .await
        .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    let done = h
        .full(
            "append_playlist_entries",
            json!({"playlistId":id,"trackIds":[track.id, track.id]}),
        )
        .await
        .unwrap();
    assert_eq!(done["appended"], 2);
    let entries = h
        .daemon
        .service
        .ctx
        .store
        .list_tracks("collection", Some(&id))
        .unwrap();
    assert_eq!(entries.len(), 2, "a repeat is kept");
    assert_eq!(
        h.full(
            "append_playlist_entries",
            json!({"playlistId":id,"trackIds":[]})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.full(
            "append_playlist_entries",
            json!({"playlistId":id,"trackIds":["missing"]})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lyrics_accept_a_visible_track_and_validate_it() {
    let h = Harness::start().await;
    // Without a visible track the tools still follow native playback (off here).
    assert_eq!(
        h.full("get_lyrics", json!({})).await.unwrap_err(),
        "UNSUPPORTED"
    );
    // A malformed visible track is an argument error, not a playback error.
    for tool in ["get_lyrics", "search_lyric_candidates"] {
        assert_eq!(
            h.full(tool, json!({"visibleTrack":{"trackName":"only a title"}}))
                .await
                .unwrap_err(),
            "INVALID_ARGUMENT",
            "{tool}"
        );
        assert_eq!(
            h.full(tool, json!({"visibleTrack":"Song"}))
                .await
                .unwrap_err(),
            "INVALID_ARGUMENT",
            "{tool}"
        );
    }
    let track = h.save_track("lyrics");
    let visible = json!({"trackId":track.id,"provider":track.provider,"trackName":track.title,
        "artistName":track.artist,"durationSeconds":200});
    let (scope, _, _) = burrata_providers::lyrics_discovery::context(
        &Value::Null,
        Some(serde_json::from_value(visible.clone()).unwrap()),
    )
    .unwrap();
    let paste = |text: &str| json!({"visibleTrack":visible,"scopeId":scope,"candidateId":"paste","text":text});
    let text = "[00:03]Example";
    let result = h.full("select_lyric_candidate", paste(text)).await.unwrap();
    assert_eq!(result["status"], "synced");
    assert_eq!(result["lines"][0]["text"], "Example");
    assert!(h
        .full("select_lyric_candidate", paste("   "))
        .await
        .is_err());
    let loaded = h
        .full("get_lyrics", json!({"visibleTrack":visible}))
        .await
        .unwrap();
    assert_eq!(loaded["pastedText"], text);
    // An owner editing the displayed paste must return its exact scope.
    let mut edit = paste("Second draft");
    edit["scopeId"] = loaded["scopeId"].clone();
    let updated = h
        .full("select_lyric_candidate", edit.clone())
        .await
        .unwrap();
    assert_eq!(updated["pastedText"], "Second draft");
    assert_ne!(updated["scopeId"], loaded["scopeId"]);
    edit["text"] = json!("Stale draft");
    assert!(h.full("select_lyric_candidate", edit).await.is_err());
    let reloaded = h
        .full("get_lyrics", json!({"visibleTrack":visible}))
        .await
        .unwrap();
    assert_eq!(reloaded["pastedText"], "Second draft");
    assert!(
        burrata_providers::lyrics_discovery::for_download(&h.daemon.service.ctx.store, &track)
            .await
            .is_none()
    );

    // Embedding writes into the file of what the server is playing, never a client-named track.
    assert_eq!(
        h.full(
            "export_lyrics",
            json!({"mode":"embed","sourceHash":"h","visibleTrack":{"trackName":"S","artistName":"A","durationSeconds":90}})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_uses_stored_listings_and_fails_closed_without_spotify() {
    let h = Harness::start().await;
    let saved = h.save_track("navigation");
    let args = json!({"trackId":saved.id});
    assert_eq!(
        h.read_only("get_cached_track_album", args.clone())
            .await
            .unwrap(),
        Value::Null
    );
    assert_eq!(
        h.read_only("get_cached_track_album", json!({"trackId":"missing"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    let spotify = "4aawyAB9vmqN3uQ7FjRGTy";
    assert_eq!(
        h.read_only("cached_spotify_artist_ref", json!({"artistId":spotify}))
            .await
            .unwrap(),
        Value::Null
    );
    assert!(h
        .read_only(
            "verify_spotify_album_membership",
            json!({"albumId":spotify,"trackId":saved.id})
        )
        .await
        .is_err());
    assert!(h
        .read_only("browse_spotify_track", json!({"trackId":spotify}))
        .await
        .is_err());
    assert_eq!(
        h.full(
            "remember_track_album_choice",
            json!({"trackId":saved.id,"release":{"provider":"musicbrainz","id":"not-reviewed"}})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.full(
            "lookup_media_context",
            json!({"confirmed":false,"request":{}})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.read_only("catalog_search_identity_links", json!({"artists":[]}))
            .await
            .unwrap(),
        json!({})
    );
    assert_eq!(h.read_only("catalog_search_release_links",json!({"releases":[{"provider":"musicbrainz","id":"5b11f4ce-a62d-471e-81fc-a69a8278c7da","sourceUrl":"https://example.test/release/wrong"}]})).await.unwrap_err(),"INVALID_ARGUMENT");
    assert_eq!(h.read_only("catalog_artist_corroborate",json!({"seed":{"artist":{"provider":"bandcamp","id":"https://localhost"}},"provider":"musicbrainz"})).await.unwrap_err(),"INVALID_ARGUMENT");
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn artist_source_matching_keeps_positions_and_never_returns_paths() {
    let h = Harness::start().await;
    let unknown = Track {
        id: "spotify:abc".into(),
        provider: "spotify".into(),
        provider_id: "abc".into(),
        title: "Nothing Local".into(),
        artist: "Nobody".into(),
        ..Default::default()
    };
    let matches = h
        .read_only(
            "match_artist_playback_sources",
            json!({"artistNames":["Nobody"],"sourceTracks":[unknown, unknown]}),
        )
        .await
        .unwrap();
    assert_eq!(matches, json!([null, null]));
    assert_eq!(
        h.read_only(
            "match_artist_playback_sources",
            json!({"artistNames":["Nobody"],"sourceTracks":"x"}),
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    let page = h
        .read_only(
            "list_artist_local_assets_page",
            json!({"names":["Fixture Artist"],"limit":10,"offset":0}),
        )
        .await
        .unwrap();
    assert_eq!(page["total"], json!(0), "{page}");
    assert_eq!(
        h.read_only(
            "list_release_owned_tracks",
            json!({"provider":"spotify","releaseId":"4aawyAB9vmqN3uQ7FjRGTy","listingIds":["spotify:abc"]}),
        )
        .await
        .unwrap(),
        json!([])
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn search_result_tools_resolve_server_ids_and_need_control() {
    let h = Harness::start().await;
    let track = h.save_track("gap");
    // A read-only token cannot change dispositions or start preparation.
    for (tool, args) in [
        (
            "set_disposition",
            json!({"trackId":track.id,"value":"shortlist"}),
        ),
        (
            "prepare_search_result_sources",
            json!({"trackIds":[track.id]}),
        ),
        ("remove_library_entity_save", json!({"id":"artist:x"})),
    ] {
        assert_eq!(
            h.read_only(tool, args).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    h.full(
        "set_disposition",
        json!({"trackId":track.id,"value":"shortlist"}),
    )
    .await
    .unwrap();
    h.full("set_disposition", json!({"trackId":track.id}))
        .await
        .unwrap();
    assert_eq!(
        h.full("set_disposition", json!({"trackId":"missing"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    assert_eq!(
        h.full(
            "prepare_search_result_sources",
            json!({"trackIds":["missing"]})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    let none = h
        .full("prepare_search_result_sources", json!({"trackIds":[]}))
        .await
        .unwrap();
    assert_eq!(none["scheduled"], json!(0));
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn library_artist_save_round_trips_and_album_save_needs_saved_tracks() {
    let h = Harness::start().await;
    let entry = json!({"id":"","kind":"artist","name":"Gap Band","provider":"musicbrainz","providerId":"5b11f4ce-a62d-471e-81fc-a69a8278c7da"});
    let saved = h
        .full("save_library_artist", json!({"entry":entry}))
        .await
        .unwrap();
    let id = saved["id"].as_str().unwrap().to_owned();
    assert_eq!(saved["name"], json!("Gap Band"));
    h.full("remove_library_entity_save", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(
        h.full(
            "save_library_album",
            json!({"entry":{"id":"","kind":"album","name":"X","artist":"Y"},"trackIds":["missing"]}),
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn radio_song_album_lookup_uses_the_visible_names() {
    let h = Harness::start().await;
    // The stored radio row lacks the album the listener sees; a name-only row was never stored.
    let stored = Track {
        id: "radio_song:stromae-formidable".into(),
        provider: "radio_song".into(),
        provider_id: "stromae-formidable".into(),
        source_url: "https://radio.example/live".into(),
        title: "Formidable".into(),
        artist: "Stromae".into(),
        ..Default::default()
    };
    h.daemon.service.ctx.store.cache_track(&stored).unwrap();
    for arguments in [
        json!({"trackId":stored.id,"track":{"provider":"radio_song","title":"Formidable","artist":"Stromae","album":"Racine carrée"}}),
        json!({"trackId":"radio_song:unknown","track":{"provider":"radio_song","title":"Formidable","artist":"Stromae","album":"Racine carrée"}}),
    ] {
        match h.read_only("resolve_track_album", arguments).await {
            Ok(result) => assert!(
                !result.to_string().contains("Album metadata is unavailable"),
                "{result}"
            ),
            Err(code) => assert!(code != "NOT_FOUND" && code != "INVALID_ARGUMENT", "{code}"),
        }
    }
    assert_eq!(
        h.read_only(
            "resolve_track_album",
            json!({"trackId":"radio_song:unknown"})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chart_snapshots_analysis_cache_and_track_prefix_answer_over_the_service() {
    let h = Harness::start().await;
    let (provider, url) = ("beatport", "https://www.beatport.com/top-100");
    assert_eq!(
        h.read_only("list_snapshots", json!({"providerId":provider,"url":url}))
            .await
            .unwrap(),
        json!([])
    );
    assert!(h
        .read_only("load_snapshot", json!({"id":"missing"}))
        .await
        .is_err());
    // A read-only token cannot write the cache; the full token round-trips a record.
    let record = json!({"namespace":"loudness","key":"a".repeat(64),"payload":{"ok":true}});
    assert_eq!(
        h.read_only("write_analysis_cache_record", record.clone())
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    h.full("write_analysis_cache_record", record).await.unwrap();
    let read = h
        .read_only(
            "read_analysis_cache_record",
            json!({"namespace":"loudness","key":"a".repeat(64)}),
        )
        .await
        .unwrap();
    assert_eq!(read["ok"], json!(true), "{read}");
    h.save_track("pre");
    let prefix = h
        .read_only("list_track_prefix", json!({"view":"all","limit":5}))
        .await
        .unwrap();
    assert!(prefix["total"].as_u64().is_some(), "{prefix}");
    assert!(!prefix.to_string().contains("localPath"), "{prefix}");
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn radio_recognition_settings_round_trip_for_every_client() {
    let h = Harness::start().await;
    let setup = h.read_only("get_release_setup", json!({})).await.unwrap();
    assert_eq!(setup["radioRecognition"], json!(true), "{setup}");
    assert!(setup["recognizerAvailable"].is_boolean(), "{setup}");
    assert!(
        !setup.to_string().contains("musicDirectory") && setup.get("toolPaths").is_none(),
        "no host paths: {setup}"
    );
    h.full("set_radio_recognition", json!({"enabled": false}))
        .await
        .unwrap();
    assert_eq!(
        h.read_only("get_release_setup", json!({})).await.unwrap()["radioRecognition"],
        json!(false)
    );
    assert_eq!(
        h.read_only("set_radio_recognition", json!({"enabled": true}))
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    h.full("set_radio_history_setting", json!({"enabled": false}))
        .await
        .unwrap();
    assert_eq!(
        h.read_only("get_radio_history_setting", json!({}))
            .await
            .unwrap(),
        json!(false)
    );
    assert!(h
        .read_only(
            "poll_radio_station",
            json!({"stationId": "no-such-station"})
        )
        .await
        .is_err());
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_waveform_and_soulseek_album_tools_answer_every_client() {
    let h = Harness::start().await;
    // No native playback on this host: no live waveform, and the reply is a clean null.
    assert_eq!(
        h.read_only(
            "get_playback_waveform",
            json!({"startSeconds": 0, "durationSeconds": 30})
        )
        .await
        .unwrap(),
        serde_json::Value::Null
    );
    // Merging changes the library: it needs the control scope and at least one other recording.
    assert_eq!(
        h.read_only(
            "merge_recordings",
            json!({"primaryId": "a", "otherIds": ["b"]})
        )
        .await
        .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    assert!(h
        .full(
            "merge_recordings",
            json!({"primaryId": "a", "otherIds": []})
        )
        .await
        .is_err());
    assert!(h
        .full(
            "merge_recordings",
            json!({"primaryId": "nope", "otherIds": ["nope2"]})
        )
        .await
        .is_err());
    // An album search needs tracks.
    assert!(h
        .read_only("find_soulseek_album_candidates", json!({"tracks": []}))
        .await
        .is_err());
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chapter_and_local_album_tools_enforce_scope_and_validate_input() {
    let h = Harness::start().await;
    assert!(h
        .read_only(
            "list_local_album_matches",
            json!({"localAlbumId": "no-such-album"})
        )
        .await
        .is_err());
    assert_eq!(
        h.read_only(
            "set_local_album_match",
            json!({"localAlbumId": "a", "targetAlbumId": "b", "decision": "confirm"})
        )
        .await
        .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    assert!(h
        .full(
            "set_local_album_match",
            json!({"localAlbumId": "a", "targetAlbumId": "b", "decision": "maybe"})
        )
        .await
        .is_err());
    // A chapter row that is not a registered chapter of an inspected source is refused, saving nothing.
    assert!(h
        .full(
            "register_chapter_track",
            json!({"track": {"id": "chapter:youtube:abc:c1", "provider": "chapter", "title": "x", "artist": "y"}})
        )
        .await
        .is_err());
    assert_eq!(
        h.read_only("register_chapter_track", json!({"track": {}}))
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    h.daemon.shutdown().await;
}

fn register_local_file(
    store: &burrata_store::storage::Store,
    dir: &std::path::Path,
    name: &str,
) -> (Track, String) {
    use burrata_core::models::LocalAsset;
    let path = dir.join(format!("{name}.flac"));
    std::fs::write(&path, b"fLaC fixture").unwrap();
    let path_text = path.to_string_lossy().into_owned();
    let track = Track {
        id: format!("local:{name}"),
        provider: "local".into(),
        provider_id: name.into(),
        title: format!("Fixture {name}"),
        artist: "Fixture Artist".into(),
        duration_seconds: Some(1.0),
        local_path: Some(path_text.clone()),
        asset_id: Some(format!("asset-{name}")),
        local_availability: "available".into(),
        artwork_url: Some(format!("file://{path_text}.jpg")),
        ..Default::default()
    };
    store
        .save_asset(&LocalAsset {
            id: format!("asset-{name}"),
            recording_id: String::new(),
            path: path_text.clone(),
            hash: format!("hash-{name}"),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            duration_seconds: Some(1.0),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track: track.clone(),
        })
        .unwrap();
    (track, path_text)
}

#[tokio::test(flavor = "multi_thread")]
async fn host_paths_reach_only_the_desktop_app_scope() {
    let h = Harness::start().await;
    let (track, path) = register_local_file(&h.daemon.service.ctx.store, h._dir.path(), "paths");
    let args = json!({"ids":[track.id.clone()]});
    // Escape the private path fragment the same way as the JSON response below.
    let secret = serde_json::to_string(path.trim_end_matches(".flac")).unwrap();
    let secret = &secret[1..secret.len() - 1];
    // Every network caller is stripped: no localPath, no absolute path.
    for result in [
        h.full("get_tracks", args.clone()).await.unwrap(),
        h.read_only("get_tracks", args.clone()).await.unwrap(),
        h.full("list_tracks", json!({"view":"all"})).await.unwrap(),
        h.full("list_track_files", json!({"trackId":track.id}))
            .await
            .unwrap(),
    ] {
        let text = result.to_string();
        assert!(
            !text.contains("localPath") && !text.contains(secret),
            "{text}"
        );
    }
    assert_eq!(
        h.daemon.service.ctx.caller,
        burrata_service::tracks::CallerScope::Remote
    );
    // Only the desktop's in-process scope keeps the host path.
    let artwork_url = format!("file://{path}.jpg");
    let mut local = h.daemon.service.ctx.clone();
    local.caller = burrata_service::tracks::CallerScope::LocalApp;
    for (tool, call_args) in [
        ("get_tracks", args.clone()),
        ("list_tracks", json!({"view":"all"})),
    ] {
        let value = burrata_service::handlers::call(&local, tool, call_args.clone())
            .await
            .unwrap();
        let row = value
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"].as_str() == Some(track.id.as_str()))
            .expect("local result includes the fixture track");
        assert_eq!(row["localPath"].as_str(), Some(path.as_str()), "{tool}");
        assert_eq!(
            row["artworkUrl"].as_str(),
            Some(artwork_url.as_str()),
            "{tool}"
        );
        let remote = burrata_service::handlers::call(&h.daemon.service.ctx, tool, call_args)
            .await
            .unwrap();
        let text = remote.to_string();
        assert!(
            !text.contains("localPath") && !text.contains(secret),
            "{tool}: {remote}"
        );
    }
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn radio_favorites_do_not_inherit_an_old_listing_code_or_unlike_that_listing() {
    let h = Harness::start().await;
    let store = &h.daemon.service.ctx.store;
    let station = burrata_providers::radio::get_radio_stations().remove(0);
    let args = json!({"stationId":station.id,"metadata":{"stationId":station.id,
        "artist":"Fixture","title":"Example","sourceUrl":"","metadataConfidence":"station"}});
    let mut legacy: Track =
        serde_json::from_value(h.full("get_radio_song_track", args.clone()).await.unwrap())
            .unwrap();
    legacy.isrc = Some("USABC1234567".into());
    burrata_providers::playlist_preferences::set_favorite_membership(store, &legacy, true).unwrap();
    let mut report: Track =
        serde_json::from_value(h.full("get_radio_song_track", args).await.unwrap()).unwrap();
    assert!(report.isrc.is_none());
    report.provenance["freshBroadcast"] = json!(true);
    let observations = json!({"radioObservations":true});
    assert_eq!(
        h.full("list_favorite_track_ids", observations.clone())
            .await
            .unwrap(),
        json!([])
    );
    h.full("set_favorite", json!({"track":report,"value":false}))
        .await
        .unwrap();
    let catalog = Track {
        id: "musicbrainz:fixture".into(),
        provider: "musicbrainz".into(),
        provider_id: "fixture".into(),
        artist: report.artist.clone(),
        title: report.title.clone(),
        provenance: json!({"catalog":{"verified":true}}),
        ..Default::default()
    };
    let key = burrata_providers::radio::observation_key(&report);
    store
        .set_provider_cache("test.radio.catalog", "musicbrainz", &json!([catalog]), 600)
        .unwrap();
    h.full("set_favorite", json!({"track":report,"value":true}))
        .await
        .unwrap();
    let reopened = burrata_store::storage::Store::open_alongside(
        &h._dir.path().join("data/burrata.sqlite"),
        burrata_daemon::hooks::store_hooks(),
    )
    .unwrap();
    assert_eq!(
        reopened.favorite_radio_observations().unwrap(),
        vec![key.clone()]
    );
    assert!(reopened
        .list_favorite_track_ids()
        .unwrap()
        .contains(&catalog.id));
    drop(reopened);
    assert_eq!(
        h.full("list_favorite_track_ids", observations.clone())
            .await
            .unwrap(),
        json!([key])
    );
    assert_eq!(
        h.full("list_favorite_track_ids", json!({})).await.unwrap(),
        json!([catalog.id, legacy.id])
    );
    h.full("set_favorite", json!({"track":report,"value":false}))
        .await
        .unwrap();
    assert_eq!(
        h.full("list_favorite_track_ids", observations)
            .await
            .unwrap(),
        json!([])
    );
    assert_eq!(
        h.full("list_favorite_track_ids", json!({})).await.unwrap(),
        json!([legacy.id])
    );
    h.daemon.shutdown().await;
}
