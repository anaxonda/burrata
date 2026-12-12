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
