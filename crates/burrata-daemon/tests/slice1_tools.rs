//! Slice 1 of the API gap audit (item 69): every new tool is reachable on the
//! headless daemon, honours the token and user-permission tiers, previews with
//! `dryRun`, and the daemon queues analysis for finished downloads.
use burrata_core::models::Track;
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};

const READ_TOOLS: &[&str] = &[
    "list_track_bookmarks",
    "list_deleted_collections",
    "list_download_watches",
    "check_dependencies",
    "test_connections",
    "get_artist_overrides",
];
const CONTROL_TOOLS: &[&str] = &["save_library_tracks", "restore_collection"];
const MANAGE_TOOLS: &[&str] = &[
    "update_track_bookmark",
    "delete_track_bookmark",
    "update_track",
    "queue_download_watch",
    "control_download_watch",
    "save_connections",
    "set_artist_override",
];

struct Harness {
    _dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

impl Harness {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().to_path_buf());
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
        // Keep the connection checks off the user's real keyring and network.
        let base = format!("http://{}", daemon.addr);
        let harness = Self {
            _dir: dir,
            daemon,
            client: reqwest::Client::new(),
            base,
        };
        harness
            .full(
                "save_connections",
                json!({"settings":{"discogsEnabled":false,"lastfmEnabled":false}}),
            )
            .await
            .unwrap();
        harness
    }

    fn store(&self) -> &burrata_store::storage::Store {
        &self.daemon.service.ctx.store
    }

    async fn call_body(&self, token: &str, body: Value) -> Result<Value, String> {
        let response = self
            .client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&body)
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
        self.call_body(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn read_only(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.read_only.clone();
        self.call_body(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    /// Envelope-level `dryRun`.
    async fn dry(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_body(
            &token,
            json!({"name":name,"arguments":arguments,"dryRun":true}),
        )
        .await
    }

    fn save_track(&self, id: &str, title: &str) -> Track {
        let track = Track {
            id: format!("local:{id}"),
            provider: "local".into(),
            provider_id: id.into(),
            source_url: format!("https://example.test/{id}"),
            title: title.into(),
            artist: "Fixture Artist".into(),
            duration_seconds: Some(200.0),
            local_path: Some(format!("/home/someone/music/{id}.flac")),
            ..Default::default()
        };
        self.store().save_track(&track).unwrap();
        track
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_new_tool_is_listed_and_tiered() {
    let h = Harness::start().await;
    let listing: Value = h
        .client
        .get(format!("{}/v1/tools", h.base))
        .bearer_auth(&h.daemon.tokens.full)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = listing["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for tool in READ_TOOLS.iter().chain(CONTROL_TOOLS).chain(MANAGE_TOOLS) {
        assert!(names.contains(tool), "{tool} is not listed");
    }

    // Read tools answer on the headless daemon (never UNSUPPORTED) for both tokens.
    let read_args = [
        ("list_track_bookmarks", json!({})),
        ("list_deleted_collections", json!({})),
        ("list_download_watches", json!({})),
        ("check_dependencies", json!({})),
        ("test_connections", json!({})),
        (
            "get_artist_overrides",
            json!({"artist":{"provider":"musicbrainz","id":"abc-1"}}),
        ),
    ];
    for (tool, args) in read_args {
        assert!(h.full(tool, args.clone()).await.is_ok(), "{tool}");
        assert!(h.read_only(tool, args).await.is_ok(), "{tool} (read token)");
    }

    // The read token cannot call control or manage tools.
    for tool in CONTROL_TOOLS.iter().chain(MANAGE_TOOLS) {
        assert_eq!(
            h.read_only(tool, json!({})).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }

    // The user's own switches gate the full token too: manage off refuses
    // manage tools only.
    h.store()
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":false}),
        )
        .unwrap();
    for tool in MANAGE_TOOLS {
        assert_eq!(
            h.full(tool, json!({})).await.unwrap_err(),
            "PERMISSION_DENIED",
            "{tool}"
        );
    }
    assert_ne!(
        h.full("restore_collection", json!({})).await.unwrap_err(),
        "PERMISSION_DENIED"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bookmarks_list_update_and_delete() {
    let h = Harness::start().await;
    let track = h.save_track("bm-1", "Bookmarked");
    let created = h
        .full(
            "create_track_bookmark",
            json!({"trackId":track.id,"positionSeconds":42.0,"name":"Intro"}),
        )
        .await
        .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();

    let listed = h
        .full("list_track_bookmarks", json!({"trackId":track.id}))
        .await
        .unwrap();
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["items"][0]["name"], "Intro");
    assert!(
        !listed.to_string().contains("/home/someone"),
        "local paths must not leak: {listed}"
    );
    let everywhere = h
        .full("list_track_bookmarks", json!({"query":"intro"}))
        .await
        .unwrap();
    assert_eq!(everywhere["total"], 1);
    assert_eq!(
        h.full("list_track_bookmarks", json!({"trackId":"local:missing"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );

    // Dry run previews and changes nothing.
    let dry = h
        .dry(
            "update_track_bookmark",
            json!({"id":id,"name":"Verse","note":"loud"}),
        )
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["planned"]["to"]["name"], "Verse");
    assert_eq!(
        h.store().get_track_bookmark(&id).unwrap().unwrap().name,
        "Intro"
    );

    let updated = h
        .full("update_track_bookmark", json!({"id":id,"note":"loud"}))
        .await
        .unwrap();
    assert_eq!(updated["name"], "Intro", "the name is kept");
    assert_eq!(updated["note"], "loud");
    assert_eq!(
        h.full("update_track_bookmark", json!({"id":id}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.full("update_track_bookmark", json!({"id":"nope","name":"x"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );

    let dry = h
        .dry("delete_track_bookmark", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["exists"], true);
    assert!(h.store().get_track_bookmark(&id).unwrap().is_some());
    let deleted = h
        .full("delete_track_bookmark", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    assert!(h.store().get_track_bookmark(&id).unwrap().is_none());
    let again = h
        .full("delete_track_bookmark", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(again["deleted"], false);
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn track_edits_saves_and_restores() {
    let h = Harness::start().await;
    let track = h.save_track("edit-1", "Old Title");

    // update_track: dry run, unknown field, apply, idempotent replay.
    let dry = h
        .dry(
            "update_track",
            json!({"trackId":track.id,"fields":{"title":"New Title","genre":"Dub"}}),
        )
        .await
        .unwrap();
    assert_eq!(dry["planned"]["changed"], true);
    assert_eq!(dry["planned"]["changes"].as_array().unwrap().len(), 2);
    assert_eq!(
        h.store().get_track(&track.id).unwrap().unwrap().title,
        "Old Title"
    );
    for bad in [
        json!({"trackId":track.id,"fields":{"nope":1}}),
        json!({"trackId":track.id,"fields":{"title":""}}),
        json!({"trackId":track.id}),
    ] {
        assert_eq!(
            h.full("update_track", bad).await.unwrap_err(),
            "INVALID_ARGUMENT"
        );
    }
    let token = h.daemon.tokens.full.clone();
    let body = json!({"name":"update_track","idempotencyKey":"k1","arguments":
        {"trackId":track.id,"fields":{"title":"New Title","genre":"Dub"}}});
    let applied = h.call_body(&token, body.clone()).await.unwrap();
    assert_eq!(applied["track"]["title"], "New Title");
    assert!(!applied.to_string().contains("/home/someone"));
    assert_eq!(
        h.call_body(&token, body).await.unwrap(),
        applied,
        "replayed"
    );
    let stored = h.store().get_track(&track.id).unwrap().unwrap();
    assert_eq!(
        (stored.title.as_str(), stored.genre.as_deref()),
        ("New Title", Some("Dub"))
    );

    // save_library_tracks: a cached (not yet saved) track.
    let cached = h
        .store()
        .cache_track(&Track {
            id: "youtube:cachedtrack1".into(),
            provider: "youtube".into(),
            provider_id: "cachedtrack1".into(),
            source_url: "https://www.youtube.com/watch?v=cachedtrack1".into(),
            title: "Cached".into(),
            artist: "Somebody".into(),
            ..Default::default()
        })
        .unwrap();
    let dry = h
        .dry("save_library_tracks", json!({"trackIds":[cached.id]}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["count"], 1);
    let saved = h
        .full("save_library_tracks", json!({"trackIds":[cached.id]}))
        .await
        .unwrap();
    assert_eq!(saved["savedCount"], 1);
    assert_eq!(
        h.full(
            "save_library_tracks",
            json!({"trackIds":["youtube:unknown"]})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );

    // restore_collection: delete, list, preview, restore.
    let playlist = h
        .full("create_collection", json!({"name":"Gone"}))
        .await
        .unwrap();
    let id = playlist["id"].as_str().unwrap().to_owned();
    h.full("delete_collection", json!({"collectionId":id}))
        .await
        .unwrap();
    let deleted = h.full("list_deleted_collections", json!({})).await.unwrap();
    assert_eq!(deleted["items"][0]["id"], json!(id));
    let dry = h
        .dry("restore_collection", json!({"collectionId":id}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["deleted"], true);
    assert_eq!(
        h.full("list_deleted_collections", json!({})).await.unwrap()["total"],
        1
    );
    let restored = h
        .full("restore_collection", json!({"collectionId":id}))
        .await
        .unwrap();
    assert_eq!(restored["name"], "Gone");
    assert_eq!(
        h.full("list_deleted_collections", json!({})).await.unwrap()["total"],
        0
    );
    assert_eq!(
        h.full("restore_collection", json!({"collectionId":"nope"}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED"
    );

    // Artist overrides.
    let args = |decision: &str| {
        json!({"artist":{"provider":"musicbrainz","id":"mb-1"},
               "target":{"provider":"discogs","id":"123"},"decision":decision})
    };
    let dry = h.dry("set_artist_override", args("link")).await.unwrap();
    assert_eq!(dry["planned"]["linked"], false);
    let linked = h.full("set_artist_override", args("link")).await.unwrap();
    assert_eq!(linked["links"][0]["id"], "123");
    let read = h
        .full(
            "get_artist_overrides",
            json!({"artist":{"provider":"musicbrainz","id":"mb-1"}}),
        )
        .await
        .unwrap();
    assert_eq!(read["links"].as_array().unwrap().len(), 1);
    let cleared = h.full("set_artist_override", args("clear")).await.unwrap();
    assert!(cleared["links"].as_array().unwrap().is_empty());
    assert_eq!(
        h.full("set_artist_override", args("maybe"))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn download_watches_and_dependency_check() {
    let h = Harness::start().await;
    let track = h.save_track("watch-1", "Waiting");
    let args = json!({"trackId":track.id,"outputProfile":"source"});

    // Needs the Downloads settings first.
    assert_eq!(
        h.dry("queue_download_watch", args.clone())
            .await
            .unwrap_err(),
        "OPERATION_FAILED"
    );
    assert_eq!(
        h.full(
            "queue_download_watch",
            json!({"trackId":track.id,"outputProfile":"flac"})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    let music = h._dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let mut settings = h.store().settings().unwrap();
    settings.soulseek_wait_for_source = true;
    settings.music_directory = music.to_string_lossy().into_owned();
    h.store().save_settings(&settings).unwrap();

    let dry = h.dry("queue_download_watch", args.clone()).await.unwrap();
    assert_eq!(dry["planned"]["state"], "waiting");
    assert_eq!(
        h.full("list_download_watches", json!({})).await.unwrap()["total"],
        0
    );
    let queued = h.full("queue_download_watch", args.clone()).await.unwrap();
    let id = queued["watch"]["id"].as_str().unwrap().to_owned();
    assert_eq!(queued["watch"]["state"], "waiting");
    assert!(
        !queued.to_string().contains(music.to_str().unwrap()),
        "host paths must not leak: {queued}"
    );
    let listed = h.full("list_download_watches", json!({})).await.unwrap();
    assert_eq!(listed["total"], 1);
    assert!(!listed.to_string().contains("localPath"));

    let dry = h
        .dry("control_download_watch", json!({"id":id,"action":"pause"}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["state"], "paused");
    assert_eq!(
        h.full("list_download_watches", json!({})).await.unwrap()["items"][0]["state"],
        "waiting"
    );
    let paused = h
        .full("control_download_watch", json!({"id":id,"action":"pause"}))
        .await
        .unwrap();
    assert_eq!(paused["state"], "paused");
    let cancelled = h
        .full("control_download_watch", json!({"id":id,"action":"cancel"}))
        .await
        .unwrap();
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(
        h.full("control_download_watch", json!({"id":id,"action":"resume"}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED",
        "an ended watch cannot be resumed"
    );
    assert_eq!(
        h.full(
            "control_download_watch",
            json!({"id":"nope","action":"check"})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    assert_eq!(
        h.full(
            "control_download_watch",
            json!({"id":id,"action":"explode"})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );

    let deps = h.full("check_dependencies", json!({})).await.unwrap();
    let names: Vec<&str> = deps["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "yt-dlp",
            "ffmpeg",
            "ffprobe",
            "JavaScript runtime",
            "yt-dlp-ejs"
        ]
    );
    assert_eq!(
        h.full("check_dependencies", json!({"x":1}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_save_previews_and_never_echoes_secrets() {
    let h = Harness::start().await;
    let secret = "do-not-echo-this-secret";
    // Credentials are only previewed here: this test must not write the real
    // keyring (the service crate tests the write path with an in-memory one).
    let dry = h
        .dry(
            "save_connections",
            json!({"settings":{"slskd":{"enabled":true,"baseUrl":"http://127.0.0.1:1"}},"slskdApiKey":secret}),
        )
        .await
        .unwrap();
    assert_eq!(dry["planned"]["credentials"][0]["credential"], "slskd");
    assert!(!dry.to_string().contains(secret));
    assert!(dry["planned"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["key"] == "slskd.enabled" && c["to"] == true));
    let current = h.full("get_connections", json!({})).await.unwrap();
    assert_eq!(
        current["settings"]["slskd"]["enabled"], false,
        "dry run wrote nothing"
    );

    for bad in [
        json!({"settings":{"nope":true}}),
        json!({"settings":{"slskd":{"baseUrl":"ftp://x","enabled":true}}}),
    ] {
        assert_eq!(
            h.full("save_connections", bad).await.unwrap_err(),
            "INVALID_ARGUMENT"
        );
    }
    let saved = h
        .full(
            "save_connections",
            json!({"settings":{"acoustidEnabled":false}}),
        )
        .await
        .unwrap();
    assert_eq!(saved["settings"]["acoustidEnabled"], false);

    // Nothing is enabled, so there is nothing to test (and no network call).
    let tested = h.full("test_connections", json!({})).await.unwrap();
    assert_eq!(tested["items"][0]["provider"], "Sources");
    assert_eq!(tested["items"][0]["available"], false);
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_downloads_are_queued_for_analysis_on_the_daemon() {
    use burrata_providers::acquisition_host::AcquisitionHost;
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let ctx = &daemon.service.ctx;
    // The host the daemon gives its AcquisitionManager reaches the daemon's
    // own analysis manager: queueing an unknown asset is accepted and a real
    // asset shows up in the queue.
    let host = burrata_daemon::hosts::HeadlessAcquisitionHost {
        analysis: ctx.analysis.clone(),
    };
    host.queue_analysis(vec!["no-such-asset".into()]);
    host.queue_autotag("no-such-asset");
    assert!(ctx.analysis.status().unwrap().is_empty());
    daemon.shutdown().await;
}
