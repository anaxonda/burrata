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
        Self::start_in(tempfile::tempdir().unwrap()).await
    }

    async fn start_in(dir: tempfile::TempDir) -> Self {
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

    async fn favorite(&self, song: &Track, value: bool) {
        self.full("set_favorite", json!({"track":song,"value":value}))
            .await
            .unwrap();
    }

    async fn radio_favorites(&self) -> Value {
        self.full("list_favorite_track_ids", json!({"includeRadioLinks":true}))
            .await
            .unwrap()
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
async fn radio_favorites_share_one_catalog_membership() {
    use burrata_providers::radio_song::{CatalogAnswers, Resolution};

    let h = Harness::start().await;
    let store = &h.daemon.service.ctx.store;
    let catalog = Track {
        id: "musicbrainz:recording".into(),
        provider: "musicbrainz".into(),
        provider_id: "recording".into(),
        title: "Fixture Song".into(),
        artist: "Fixture Artist".into(),
        provenance: json!({"catalog":{"verified":true}}),
        ..Default::default()
    };
    let songs = ["one", "two"].map(|id| Track {
        id: format!("radio_song:{id}"),
        provider: "radio_song".into(),
        provider_id: id.into(),
        title: catalog.title.clone(),
        artist: catalog.artist.clone(),
        ..Default::default()
    });
    // Use the resolver's actual adoption path with offline catalog rows.
    for song in &songs {
        assert!(matches!(
            CatalogAnswers::default().adopt(store, song, &mut vec![catalog.clone()], "musicbrainz"),
            Some(Resolution::Resolved(_))
        ));
    }
    store.cache_track(&catalog).unwrap();
    for song in [&songs[0], &songs[0], &songs[1]] {
        h.full("set_favorite", json!({"track":song,"value":true}))
            .await
            .unwrap();
    }
    let playlist = burrata_providers::playlist_preferences::load(store)
        .unwrap()
        .favorites_playlist_id;
    let members = || store.list_tracks("collection", Some(&playlist)).unwrap();
    assert_eq!(members().len(), 1);
    assert_eq!(members()[0].id, catalog.id);
    assert_eq!(
        h.full("list_favorite_track_ids", json!({})).await.unwrap(),
        json!([catalog.id])
    );
    let listed = h
        .full("list_favorite_track_ids", json!({"includeRadioLinks":true}))
        .await
        .unwrap();
    assert_eq!(listed["items"], json!([catalog.id]));
    assert_eq!(listed["total"], 1);
    for song in &songs {
        assert_eq!(listed["radioLinks"][song.id.as_str()], catalog.id);
    }
    h.full("set_favorite", json!({"track":songs[0],"value":false}))
        .await
        .unwrap();
    assert!(members().is_empty());
    assert_eq!(
        h.full("list_favorite_track_ids", json!({})).await.unwrap(),
        json!([])
    );
    // A fallback like saved before the link existed must still be removable.
    burrata_providers::playlist_preferences::set_favorite_membership(store, &songs[0], true)
        .unwrap();
    let fallback = h
        .full("list_favorite_track_ids", json!({"includeRadioLinks":true}))
        .await
        .unwrap();
    assert_eq!(fallback["items"], json!([songs[0].id]));
    assert_eq!(fallback["radioLinks"], json!({}));
    h.full("set_favorite", json!({"track":songs[0],"value":false}))
        .await
        .unwrap();
    assert!(members().is_empty());
    // When both representations were liked, one click must clear both.
    burrata_providers::playlist_preferences::set_favorite_membership(store, &songs[0], true)
        .unwrap();
    burrata_providers::playlist_preferences::set_favorite_membership(store, &catalog, true)
        .unwrap();
    assert_eq!(members().len(), 2);
    h.full("set_favorite", json!({"track":songs[0],"value":false}))
        .await
        .unwrap();
    assert!(members().is_empty());
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn radio_favorites_distinguish_recordings_after_catalog_refresh_and_restart() {
    check_radio_favorites(true, false).await;
    check_radio_favorites(false, false).await;
    check_radio_favorites(false, true).await;
}

fn radio_versions() -> [(Track, Track); 2] {
    use burrata_providers::radio::radio_song_track;

    let station = serde_json::from_value(json!({
        "id":"fixture", "name":"Fixture", "sourceUrl":"", "streamUrl":""
    }))
    .unwrap();
    ["USABC1234567", "USABC1234568"].map(|code| {
        let metadata = serde_json::from_value(json!({
            "stationId":"fixture", "artist":"Fixture Artist", "title":"Fixture Song",
            "sourceUrl":"", "metadataConfidence":"high", "identifiers":{"isrc":code}
        }))
        .unwrap();
        let song = radio_song_track(&station, &metadata);
        assert_eq!(song.isrc.as_deref(), Some(code));
        let catalog = Track {
            id: format!("musicbrainz:{code}"),
            provider: "musicbrainz".into(),
            provider_id: code.into(),
            title: song.title.clone(),
            artist: song.artist.clone(),
            isrc: song.isrc.clone(),
            provenance: json!({"catalog":{"verified":true}}),
            ..Default::default()
        };
        (song, catalog)
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn uncoded_unlike_preserves_a_coded_legacy_favorite() {
    use burrata_providers::radio_song::{CatalogAnswers, Resolution};
    let [(mut station, studio), (legacy, _)] = radio_versions();
    station.isrc = None;
    station.provenance["recognitionIdentifiers"] = json!({});
    assert_eq!(station.id, legacy.id);
    let mut h = Harness::start().await;
    let store = &h.daemon.service.ctx.store;
    burrata_providers::playlist_preferences::set_favorite_membership(store, &legacy, true).unwrap();
    assert!(matches!(
        CatalogAnswers::default().adopt(store, &station, &mut vec![studio.clone()], "musicbrainz"),
        Some(Resolution::Resolved(_))
    ));
    h.favorite(&studio, true).await;
    h.daemon.shutdown().await;
    h = Harness::start_in(h._dir).await;
    let list = h.radio_favorites().await;
    assert_eq!(list["total"], 2);
    assert_eq!(list["radioLinks"][station.id.as_str()], studio.id);
    for _ in 0..2 {
        h.favorite(&station, false).await;
        let list = h.radio_favorites().await;
        assert_eq!(list["items"], json!([legacy.id]));
        assert_eq!(
            list["radioLinksByIsrc"][legacy.id.as_str()]["USABC1234568"],
            legacy.id
        );
        let store = &h.daemon.service.ctx.store;
        let playlist = burrata_providers::playlist_preferences::load(store)
            .unwrap()
            .favorites_playlist_id;
        let members = store.list_tracks("collection", Some(&playlist)).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].id, legacy.id);
        assert_eq!(members[0].isrc, legacy.isrc);
    }
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn playlist_shortcuts_save_the_broadcast_after_another_version_was_unliked() {
    std::env::set_var("BURRATA_NO_RADIO_RESOLUTION", "1");
    let [(mut studio, _), (coded, _)] = radio_versions();
    studio.isrc = None;
    studio.provenance["recognitionIdentifiers"] = json!({});
    studio.album = Some("Studio".into());
    studio.duration_seconds = Some(180.0);
    let concert = Track {
        album: Some("Concert".into()),
        duration_seconds: Some(210.0),
        ..studio.clone()
    };
    for unique_first in [false, true] {
        let mut h = Harness::start().await;
        h.favorite(&studio, true).await;
        let mut sparse = studio.clone();
        sparse.album = None;
        h.favorite(&sparse, true).await;
        assert_eq!(h.radio_favorites().await["items"], json!([studio.id]));
        h.favorite(&studio, false).await;
        assert_eq!(h.radio_favorites().await["total"], 0);
        let store = &h.daemon.service.ctx.store;
        store.cache_track(&concert).unwrap();
        let ordered = store.create_collection("Ordered").unwrap();
        let regular = store.create_collection("Regular").unwrap();
        for unique in [unique_first, !unique_first] {
            let target = if unique { &regular } else { &ordered };
            // The desktop shortcut sends the broadcast, not a Favorites listing.
            burrata_service::shared::edit_collection_entries(
                store,
                None,
                &target.id,
                std::slice::from_ref(&concert),
                unique,
            )
            .unwrap();
        }
        let mixed = store.create_collection("Mixed").unwrap();
        store
            .append_playlist_entries(
                &mixed.id,
                &[concert.clone(), coded.clone(), concert.clone()],
            )
            .unwrap();
        store
            .add_to_collection(&regular.id, std::slice::from_ref(&concert))
            .unwrap();
        h.daemon.shutdown().await;
        h = Harness::start_in(h._dir).await;
        let store = &h.daemon.service.ctx.store;
        let original = store.get_library_track(&studio.id).unwrap().unwrap();
        assert_eq!(original.album, studio.album);
        assert_eq!(original.duration_seconds, studio.duration_seconds);
        assert!(!original.favorite);
        let selected = format!("{}#uncoded", studio.id);
        for target in [&regular, &ordered] {
            let rows = store.list_tracks("collection", Some(&target.id)).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, selected);
            assert_eq!(rows[0].album, concert.album);
            assert_eq!(rows[0].duration_seconds, concert.duration_seconds);
        }
        let entries = store.list_playlist_occurrences(&mixed.id).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].listing_id, selected);
        assert_eq!(entries[1].listing_id, format!("{}#USABC1234568", studio.id));
        assert_eq!(entries[2].listing_id, selected);
        h.favorite(&concert, true).await;
        assert_eq!(h.radio_favorites().await["items"], json!([selected]));
        h.daemon.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_radio_versions_keep_their_playlist_slots_after_unlike() {
    std::env::set_var("BURRATA_NO_RADIO_RESOLUTION", "1");
    let [(mut song, _), _] = radio_versions();
    song.isrc = None;
    song.provenance["recognitionIdentifiers"] = json!({});
    let [a, b, c] =
        [("Studio", 180.0), ("Concert", 200.0), ("Acoustic", 220.0)].map(|(album, seconds)| {
            Track {
                album: Some(album.into()),
                duration_seconds: Some(seconds),
                ..song.clone()
            }
        });
    for bare in [false, true] {
        let mut h = Harness::start().await;
        if bare {
            h.favorite(&b, true).await;
        }
        h.favorite(&a, true).await;
        tokio::join!(h.favorite(&b, true), h.favorite(&b, true));
        assert_eq!(h.radio_favorites().await["total"], 2);
        let store = &h.daemon.service.ctx.store;
        let regular = store.create_collection("Regular").unwrap();
        let ordered = store.create_collection("Ordered").unwrap();
        let favorites = burrata_providers::playlist_preferences::load(store)
            .unwrap()
            .favorites_playlist_id;
        let saved = store
            .list_tracks("collection", Some(&favorites))
            .unwrap()
            .into_iter()
            .find(|row| row.album == b.album)
            .unwrap();
        assert_eq!(
            saved.id,
            if bare {
                b.id.clone()
            } else {
                format!("{}#uncoded", b.id)
            }
        );
        store
            .add_to_collection(&regular.id, std::slice::from_ref(&saved))
            .unwrap();
        store
            .append_playlist_entries(&ordered.id, std::slice::from_ref(&saved))
            .unwrap();
        h.favorite(&b, false).await;
        store.cache_track(&c).unwrap();
        h.favorite(&c, true).await;
        h.daemon.shutdown().await;
        h = Harness::start_in(h._dir).await;
        let store = &h.daemon.service.ctx.store;
        for collection in [&regular, &ordered] {
            let rows = store
                .list_tracks("collection", Some(&collection.id))
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, saved.id);
            assert_eq!(rows[0].album, b.album);
            assert_eq!(rows[0].duration_seconds, b.duration_seconds);
        }
        let rows = store.list_tracks("collection", Some(&favorites)).unwrap();
        assert_eq!(rows.len(), 2);
        for expected in [&a, &c] {
            assert!(rows.iter().any(|row| row.album == expected.album
                && row.duration_seconds == expected.duration_seconds));
        }
        h.favorite(&b, true).await;
        assert_eq!(
            store
                .radio_recording_links(true)
                .unwrap()
                .uncoded_fallback(&b),
            Some(&saved.id)
        );
        h.daemon.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn uncoded_likes_resolve_competing_recordings_before_using_a_cached_link() {
    use burrata_providers::radio_song::{CatalogAnswers, Resolution};
    std::env::set_var("BURRATA_NO_RADIO_RESOLUTION", "1");
    for by_album in [true, false] {
        let [(mut a, mut studio), (mut b, mut live)] = radio_versions();
        for song in [&mut a, &mut b] {
            song.isrc = None;
            song.provenance["recognitionIdentifiers"] = json!({});
        }
        if by_album {
            studio.album = Some("Studio".into());
            live.album = Some("Concert".into());
            a.album = studio.album.clone();
            b.album = live.album.clone();
        } else {
            studio.duration_seconds = Some(180.0);
            live.duration_seconds = Some(200.0);
            a.duration_seconds = studio.duration_seconds;
            b.duration_seconds = live.duration_seconds;
        }
        assert_eq!(a.id, b.id);
        // With no catalog answer for B, history must not change its identity.
        // Exercise both save orders, including two fully offline favorites.
        for resolved in [true, false] {
            for b_first in [false, true] {
                let mut h = Harness::start().await;
                let store = &h.daemon.service.ctx.store;
                if b_first {
                    h.favorite(&b, true).await;
                }
                if resolved {
                    assert!(matches!(
                        CatalogAnswers::default().adopt(
                            store,
                            &a,
                            &mut vec![studio.clone()],
                            "musicbrainz"
                        ),
                        Some(Resolution::Resolved(_))
                    ));
                }
                h.favorite(&a, true).await;
                h.favorite(&b, true).await;
                assert_eq!(h.radio_favorites().await["total"], 2);
                store.cache_track(&a).unwrap();
                h.daemon.shutdown().await;
                h = Harness::start_in(h._dir).await;
                let mut sparse = a.clone();
                sparse.album = None;
                sparse.duration_seconds = None;
                let before = h.radio_favorites().await;
                h.favorite(&sparse, false).await;
                assert_eq!(h.radio_favorites().await["items"], before["items"]);
                h.favorite(&a, false).await;
                let store = &h.daemon.service.ctx.store;
                let playlist = burrata_providers::playlist_preferences::load(store)
                    .unwrap()
                    .favorites_playlist_id;
                let members = store.list_tracks("collection", Some(&playlist)).unwrap();
                assert_eq!(members.len(), 1);
                assert_eq!(members[0].album, b.album);
                assert_eq!(members[0].duration_seconds, b.duration_seconds);
                assert_eq!(h.radio_favorites().await["items"], json!([members[0].id]));
                let links = store.radio_recording_links(true).unwrap();
                assert_eq!(links.uncoded_fallback(&b), Some(&members[0].id));
                assert_eq!(links.uncoded_fallback(&a), None);
                // Reverse the removal order as well.
                h.favorite(&a, true).await;
                h.favorite(&b, false).await;
                let remaining = store.list_tracks("collection", Some(&playlist)).unwrap();
                assert_eq!(remaining.len(), 1);
                assert_eq!(remaining[0].album, a.album);
                assert_eq!(remaining[0].duration_seconds, a.duration_seconds);
                assert_eq!(h.radio_favorites().await["items"], json!([remaining[0].id]));
                h.favorite(&a, false).await;
                assert_eq!(h.radio_favorites().await["total"], 0);
                h.daemon.shutdown().await;
            }
        }
        for liked in [false, true] {
            let mut h = Harness::start().await;
            let store = &h.daemon.service.ctx.store;
            assert!(matches!(
                CatalogAnswers::default().adopt(
                    store,
                    &a,
                    &mut vec![studio.clone()],
                    "musicbrainz"
                ),
                Some(Resolution::Resolved(_))
            ));
            if liked {
                h.favorite(&a, true).await;
            }
            // Only the handler's lookup can establish B's link.
            store
                .set_provider_cache(
                    "test-radio-musicbrainz",
                    &b.id,
                    &json!([studio, live]),
                    3600,
                )
                .unwrap();
            h.favorite(&b, true).await;
            let list = h.radio_favorites().await;
            let items = list["items"].as_array().unwrap();
            assert!(items.contains(&json!(live.id)));
            assert_eq!(items.contains(&json!(studio.id)), liked);
            assert_eq!(items.len(), if liked { 2 } else { 1 });

            // A catalog refresh can replace the release shown on the listing.
            let mut refreshed = live.clone();
            refreshed.album = Some("Reissue".into());
            refreshed.duration_seconds = Some(240.0);
            store.cache_track(&refreshed).unwrap();
            h.daemon.shutdown().await;
            h = Harness::start_in(h._dir).await;
            let links = h
                .daemon
                .service
                .ctx
                .store
                .radio_recording_links(true)
                .unwrap();
            assert_eq!(links.recording(&b), Some(&live.id));
            assert_eq!(links.recording(&a), liked.then_some(&studio.id));
            assert!(links
                .recording(&Track {
                    id: a.id.clone(),
                    ..Default::default()
                })
                .is_none());
            h.favorite(&b, false).await;
            assert_eq!(
                h.radio_favorites().await["items"],
                if liked { json!([studio.id]) } else { json!([]) }
            );
            h.daemon.shutdown().await;
        }
    }
}

async fn coded_playback_does_not_choose_the_album_for_an_uncoded_like() {
    use burrata_providers::radio_song::{CatalogAnswers, Resolution};
    let [(a, mut studio), (mut station, mut live)] = radio_versions();
    studio.album = Some("Studio".into());
    live.album = Some("Concert".into());
    station.album = live.album.clone();
    station.isrc = None;
    station.provenance["recognitionIdentifiers"] = json!({});
    assert_eq!(a.id, station.id);
    let mut h = Harness::start().await;
    let store = &h.daemon.service.ctx.store;
    assert!(matches!(
        CatalogAnswers::default().adopt(store, &a, &mut vec![studio.clone()], "musicbrainz"),
        Some(Resolution::Resolved(_))
    ));
    assert!(store
        .radio_recording_links(false)
        .unwrap()
        .recording(&station)
        .is_none());
    // With lookup offline, the handler must save the observation, never studio.
    h.favorite(&station, true).await;
    assert_eq!(h.radio_favorites().await["items"], json!([station.id]));
    h.favorite(&station, false).await;
    h.favorite(&a, true).await;
    assert!(h.radio_favorites().await["radioLinks"][station.id.as_str()].is_null());
    h.favorite(&station, false).await;
    assert_eq!(h.radio_favorites().await["items"], json!([studio.id]));
    h.favorite(&a, false).await;

    // Feed the resolver competing rows without contacting a provider.
    assert!(matches!(CatalogAnswers::default().adopt(
        store, &station, &mut vec![studio.clone(), live.clone()], "musicbrainz"
    ), Some(Resolution::Resolved(saved)) if saved.id == live.id));
    h.favorite(&station, true).await;
    store.cache_track(&live).unwrap();
    h.daemon.shutdown().await;
    h = Harness::start_in(h._dir).await;
    let list = h.radio_favorites().await;
    assert_eq!(list["items"], json!([live.id]));
    assert_eq!(list["radioLinks"][station.id.as_str()], live.id);
    h.favorite(&a, false).await;
    assert_eq!(h.radio_favorites().await["items"], json!([live.id]));
    h.favorite(&station, false).await;
    assert_eq!(h.radio_favorites().await["total"], 0);
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn radio_likes_keep_uncoded_and_recognized_versions_separate() {
    use burrata_providers::radio_song::{CatalogAnswers, Resolution};
    std::env::set_var("BURRATA_NO_RADIO_RESOLUTION", "1");
    coded_playback_does_not_choose_the_album_for_an_uncoded_like().await;
    let [(mut station, mut studio), (b, live)] = radio_versions();
    station.isrc = None;
    station.provenance["recognitionIdentifiers"] = json!({});
    studio.isrc = None;
    let fallback = format!("{}#USABC1234568", b.id);
    for station_first in [true, false] {
        let mut h = Harness::start().await;
        for uncoded in [station_first, !station_first] {
            let song = if uncoded {
                assert!(matches!(
                    CatalogAnswers::default().adopt(
                        &h.daemon.service.ctx.store,
                        &station,
                        &mut vec![studio.clone()],
                        "musicbrainz"
                    ),
                    Some(Resolution::Resolved(_))
                ));
                &station
            } else {
                &b
            };
            h.favorite(song, true).await;
        }
        h.daemon.shutdown().await;
        h = Harness::start_in(h._dir).await;
        let list = h.radio_favorites().await;
        assert_eq!(list["total"], 2);
        assert!(list["items"].as_array().unwrap().contains(&json!(fallback)));
        assert_eq!(list["radioLinks"][station.id.as_str()], studio.id);
        assert!(list["radioLinksByIsrc"][b.id.as_str()]["USABC1234568"].is_null());
        h.favorite(&b, false).await;
        assert_eq!(h.radio_favorites().await["items"], json!([studio.id]));

        // Supply the ordinary search's competing rows offline, in both orders.
        let mut hits = vec![studio.clone(), live.clone()];
        if !station_first {
            hits.reverse();
        }
        assert!(matches!(CatalogAnswers::default().adopt(
            &h.daemon.service.ctx.store, &b, &mut hits, "musicbrainz"
        ), Some(Resolution::Resolved(saved)) if saved.id == live.id));
        h.favorite(&b, true).await;
        h.daemon.shutdown().await;
        h = Harness::start_in(h._dir).await;
        let list = h.radio_favorites().await;
        assert_eq!(list["total"], 2);
        assert_eq!(list["radioLinks"][station.id.as_str()], studio.id);
        assert_eq!(
            list["radioLinksByIsrc"][b.id.as_str()]["USABC1234568"],
            live.id
        );
        let (remove, keep) = if station_first {
            (&b, &studio)
        } else {
            (&station, &live)
        };
        h.favorite(remove, false).await;
        assert_eq!(h.radio_favorites().await["items"], json!([keep.id]));
        h.daemon.shutdown().await;
    }

    // A bare station favorite must remain removable after a coded lookup.
    let h = Harness::start().await;
    h.favorite(&station, true).await;
    assert!(matches!(
        CatalogAnswers::default().adopt(
            &h.daemon.service.ctx.store,
            &b,
            &mut vec![live.clone()],
            "musicbrainz"
        ),
        Some(Resolution::Resolved(_))
    ));
    h.favorite(&b, true).await;
    h.favorite(&station, false).await;
    assert_eq!(h.radio_favorites().await["items"], json!([live.id]));
    h.daemon.shutdown().await;

    let [(a, _), (b, _)] = radio_versions();
    // History caches the same bare ID before or after the favorite is saved.
    for original in [&station, &a] {
        let mut h = Harness::start().await;
        h.daemon.service.ctx.store.cache_track(&b).unwrap();
        if original.isrc.is_some() {
            // Older versions saved coded favorites without a suffix.
            burrata_providers::playlist_preferences::set_favorite_membership(
                &h.daemon.service.ctx.store,
                original,
                true,
            )
            .unwrap();
        } else {
            h.favorite(original, true).await;
        }
        let store = &h.daemon.service.ctx.store;
        let saved = store.get_track(&original.id).unwrap().unwrap();
        assert_eq!(saved.isrc, original.isrc);
        store.cache_track(&b).unwrap();
        h.daemon.shutdown().await;
        h = Harness::start_in(h._dir).await;
        let list = h.radio_favorites().await;
        let codes = &list["radioLinksByIsrc"][b.id.as_str()];
        assert!(codes["USABC1234568"].is_null());
        if original.isrc.is_some() {
            assert_eq!(codes["USABC1234567"], original.id);
        }
        h.favorite(&b, false).await;
        assert_eq!(h.radio_favorites().await["items"], json!([original.id]));
        let store = &h.daemon.service.ctx.store;
        let saved = store.get_track(&original.id).unwrap().unwrap();
        assert_eq!(saved.isrc, original.isrc);
        h.favorite(original, false).await;
        assert_eq!(h.radio_favorites().await["total"], 0);
        h.daemon.shutdown().await;
    }

    // Two unresolved songs, including a favorite saved with the old bare ID.
    for legacy in [true, false] {
        let mut h = Harness::start().await;
        if legacy {
            burrata_providers::playlist_preferences::set_favorite_membership(
                &h.daemon.service.ctx.store,
                &a,
                true,
            )
            .unwrap();
        } else {
            h.favorite(&a, true).await;
        }
        h.favorite(&b, false).await;
        h.favorite(&b, true).await;
        h.daemon.shutdown().await;
        h = Harness::start_in(h._dir).await;
        let listed = h.radio_favorites().await;
        assert_eq!(listed["total"], 2);
        if legacy {
            assert_eq!(
                listed["radioLinksByIsrc"][a.id.as_str()]["USABC1234567"],
                a.id
            );
            h.favorite(&station, true).await;
            assert_eq!(h.radio_favorites().await["total"], 3);
            h.daemon.shutdown().await;
            h = Harness::start_in(h._dir).await;
        }
        h.favorite(&a, false).await;
        if legacy {
            assert_eq!(h.radio_favorites().await["total"], 2);
            h.favorite(&station, false).await;
        }
        assert_eq!(
            h.radio_favorites().await["items"],
            json!([format!("{}#USABC1234568", b.id)])
        );
        h.daemon.shutdown().await;
    }
}

async fn check_radio_favorites(studio_has_isrc: bool, uncoded_first: bool) {
    use burrata_providers::radio_song::{CatalogAnswers, Resolution};
    let [(a, mut studio), (b, live)] = radio_versions();
    assert_eq!(a.id, b.id);
    if !studio_has_isrc {
        studio.isrc = None;
    }
    let mut h = Harness::start().await;
    let mut first = a.clone();
    if uncoded_first {
        first.isrc = None;
        first.provenance["recognitionIdentifiers"] = json!({});
    }
    for (song, catalog) in [(&first, &studio), (&b, &live)] {
        assert!(matches!(
            CatalogAnswers::default().adopt(
                &h.daemon.service.ctx.store,
                song,
                &mut vec![catalog.clone()],
                "musicbrainz"
            ),
            Some(Resolution::Resolved(_))
        ));
        if catalog.id == studio.id {
            if uncoded_first {
                h.full("set_favorite", json!({"track":first,"value":true}))
                    .await
                    .unwrap();
                h.full("set_favorite", json!({"track":b,"value":false}))
                    .await
                    .unwrap();
                assert_eq!(
                    h.full("list_favorite_track_ids", json!({})).await.unwrap(),
                    json!([studio.id])
                );
                // Only a real catalog answer may add recognition evidence to A.
                assert!(matches!(
                    CatalogAnswers::default().adopt(
                        &h.daemon.service.ctx.store,
                        &a,
                        &mut vec![studio.clone()],
                        "musicbrainz"
                    ),
                    Some(Resolution::Resolved(_))
                ));
            }
            h.full("set_favorite", json!({"track":a,"value":true}))
                .await
                .unwrap();
            // A later uncoded observation and a catalog refresh must retain A's evidence.
            let mut alias = a.clone();
            alias.provider_id = "another-broadcast".into();
            alias.id = format!("radio_song:{}", alias.provider_id);
            alias.isrc = None;
            let store = &h.daemon.service.ctx.store;
            assert!(matches!(
                CatalogAnswers::default().adopt(
                    store,
                    &alias,
                    &mut vec![studio.clone()],
                    "musicbrainz"
                ),
                Some(Resolution::Resolved(_))
            ));
            store.cache_track(&studio).unwrap();
            let listed = h
                .full("list_favorite_track_ids", json!({"includeRadioLinks":true}))
                .await
                .unwrap();
            if uncoded_first {
                assert_eq!(listed["radioLinks"][first.id.as_str()], studio.id);
            }
            let codes = &listed["radioLinksByIsrc"][a.id.as_str()];
            assert_eq!(codes["USABC1234567"], studio.id);
            assert!(codes["USABC1234568"].is_null());
            assert!(h
                .daemon
                .service
                .ctx
                .store
                .radio_recording_links(false)
                .unwrap()
                .recording(&b)
                .is_none());
            h.full("set_favorite", json!({"track":b,"value":false}))
                .await
                .unwrap();
            assert_eq!(
                h.full("list_favorite_track_ids", json!({})).await.unwrap(),
                json!([studio.id])
            );
        }
    }
    for reopen in [false, true] {
        if reopen {
            h.daemon.service.ctx.store.cache_track(&studio).unwrap();
            h.daemon.shutdown().await;
            h = Harness::start_in(h._dir).await;
        }
        let links = h
            .daemon
            .service
            .ctx
            .store
            .radio_recording_links(false)
            .unwrap();
        // A fresh search for B must reject A even if it is the only hit.
        let mut hits = vec![studio.clone()];
        assert!(CatalogAnswers::default()
            .adopt(&h.daemon.service.ctx.store, &b, &mut hits, "musicbrainz")
            .is_none());
        assert!(hits.is_empty());
        assert_eq!(links.recording(&b), Some(&live.id));
        assert_eq!(links.recording(&a), Some(&studio.id));
        if uncoded_first {
            assert_eq!(links.recording(&first), Some(&studio.id));
        } else {
            assert!(!links.by_id.contains_key(&a.id));
        }
        h.full("set_favorite", json!({"track":b,"value":true}))
            .await
            .unwrap();
        let listed = h
            .full("list_favorite_track_ids", json!({"includeRadioLinks":true}))
            .await
            .unwrap();
        assert_eq!(listed["total"], 2);
        let codes = &listed["radioLinksByIsrc"][a.id.as_str()];
        assert_eq!(codes["USABC1234567"], studio.id);
        assert_eq!(codes["USABC1234568"], live.id);
        h.full("set_favorite", json!({"track":b,"value":false}))
            .await
            .unwrap();
        assert_eq!(
            h.full("list_favorite_track_ids", json!({})).await.unwrap(),
            json!([studio.id])
        );
    }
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
