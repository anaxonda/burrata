//! Slice 7 of the API gap audit (item 69): portable playlists, local playlist
//! files, mirror options and sync, hierarchy and remote bindings on the
//! headless daemon. No network: previews and imports use local data only.
use burrata_core::models::Track;
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};

const READ_TOOLS: &[&str] = &[
    "preview_portable_playlist_export",
    "render_portable_playlist_export",
    "preview_history_playlist_export",
    "render_history_playlist_export",
    "resolve_portable_playback_candidate",
    "scan_local_playlists",
    "get_playlist_mirror_options",
    "get_history_mirror_options",
    "list_remote_playlist_bindings",
];
const CONTROL_TOOLS: &[&str] = &["preview_portable_playlist_import"];
const MANAGE_TOOLS: &[&str] = &[
    "apply_portable_playlist_import",
    "import_local_playlist",
    "place_imported_playlist_items",
    "set_playlist_mirror_options",
    "set_history_mirror_options",
    "sync_playlists",
    "resume_playlist_mirror",
    "save_playlist_hierarchy",
    "set_remote_playlist_write_sync_enabled",
];

struct Harness {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

impl Harness {
    async fn start() -> Self {
        // The dev-dependency `test-isolation` feature keeps the engine away from
        // the developer's real ~/Music (see playlist_files).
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
            dir,
            daemon,
            client: reqwest::Client::new(),
            base,
        }
    }

    fn store(&self) -> &burrata_store::storage::Store {
        &self.daemon.service.ctx.store
    }

    fn save_track(&self, id: &str) -> Track {
        let track = Track {
            id: format!("youtube:{id}vid"),
            provider: "youtube".into(),
            provider_id: format!("{id}vid"),
            source_url: format!("https://example.test/{id}"),
            title: "Fixture Song".into(),
            artist: "Fixture Artist".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        };
        self.store().save_track(&track).unwrap();
        track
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

    async fn dry(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_body(
            &token,
            json!({"name":name,"arguments":arguments,"dryRun":true}),
        )
        .await
    }
}

fn no_paths(value: &Value, harness: &Harness) {
    let text = value.to_string();
    let root = harness.dir.path().to_string_lossy().into_owned();
    assert!(!text.contains(&root), "host path leaked: {text}");
}

impl Harness {
    async fn playlist_with_track(&self) -> String {
        let track = self.save_track("pl1");
        self.full("create_playlist", json!({"name":"Fixture List"}))
            .await
            .unwrap();
        let id = self
            .store()
            .list_collections()
            .unwrap()
            .into_iter()
            .find(|c| c.name == "Fixture List")
            .unwrap()
            .id;
        self.full(
            "add_tracks_to_playlist",
            json!({"playlistId":id,"trackIds":[track.id]}),
        )
        .await
        .unwrap();
        id
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tool_is_listed_and_tiered() {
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
    for tool in CONTROL_TOOLS.iter().chain(MANAGE_TOOLS) {
        assert_eq!(
            h.read_only(tool, json!({})).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    h.store()
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":false,"manage":false}),
        )
        .unwrap();
    for tool in MANAGE_TOOLS.iter().chain(CONTROL_TOOLS) {
        assert_eq!(
            h.full(tool, json!({})).await.unwrap_err(),
            "PERMISSION_DENIED",
            "{tool}"
        );
    }
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn portable_export_renders_text_and_round_trips_through_import() {
    let h = Harness::start().await;
    let id = h.playlist_with_track().await;
    let preview = h
        .full(
            "preview_portable_playlist_export",
            json!({"collectionId":id}),
        )
        .await
        .unwrap();
    no_paths(&preview, &h);
    let rendered = h
        .full(
            "render_portable_playlist_export",
            json!({"collectionId":id,"options":{"purpose":"share"}}),
        )
        .await
        .unwrap();
    let text = rendered["text"].as_str().unwrap().to_owned();
    assert!(text.contains("#EXTM3U"), "{text}");
    no_paths(&rendered, &h);
    assert_eq!(
        h.full(
            "render_portable_playlist_export",
            json!({"collectionId":"nope"})
        )
        .await
        .is_err(),
        true
    );
    assert_eq!(
        h.full(
            "render_portable_playlist_export",
            json!({"collectionId":id,"options":{"purpose":"zip"}})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    let history = h
        .full("render_history_playlist_export", json!({}))
        .await
        .unwrap();
    assert!(history["text"].is_string());
    // The preview's mark goes with every file; any other mark is refused.
    let counted = h
        .full("preview_history_playlist_export", json!({}))
        .await
        .unwrap();
    assert_eq!(counted["fileCount"], 1);
    let part = |snapshot: Value| json!({"file":1,"snapshot":snapshot});
    let file = h
        .full(
            "render_history_playlist_export",
            part(counted["snapshot"].clone()),
        )
        .await
        .unwrap();
    assert_eq!(file["text"], history["text"]);
    assert!(h
        .full("render_history_playlist_export", part(json!("5-other")))
        .await
        .is_err());
    // Preview, then apply (dry run first); the playlist appears once.
    let before = h.store().list_collections().unwrap().len();
    let imported = h
        .full(
            "preview_portable_playlist_import",
            json!({"text":text,"options":{"destinationName":"Imported Copy"}}),
        )
        .await
        .unwrap();
    let preview_id = imported["previewId"].as_str().unwrap().to_owned();
    let hash = imported["sourceHash"].as_str().unwrap().to_owned();
    let args = json!({"text":text,"previewId":preview_id,"expectedSourceHash":hash,"destinationName":"Imported Copy"});
    let dry = h
        .dry("apply_portable_playlist_import", args.clone())
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(h.store().list_collections().unwrap().len(), before);
    let applied = h
        .full("apply_portable_playlist_import", args)
        .await
        .unwrap();
    no_paths(&applied, &h);
    assert_eq!(h.store().list_collections().unwrap().len(), before + 1);
    // A stale hash is refused.
    assert!(h
        .full(
            "apply_portable_playlist_import",
            json!({"text":text,"previewId":preview_id,"expectedSourceHash":"0000"})
        )
        .await
        .is_err());
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_playlist_files_are_named_by_id_never_by_path() {
    let h = Harness::start().await;
    let folder = h.dir.path().join("playlists");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("mix.m3u8"),
        "#EXTM3U\n#EXTINF:1,Fake Artist - Fake Song\nfake-song.mp3\n",
    )
    .unwrap();
    let mut settings = h.store().settings().unwrap();
    settings.music_directory = h.dir.path().join("music").to_string_lossy().into_owned();
    settings.playlist_directories = vec![folder.to_string_lossy().into_owned()];
    h.store().save_settings(&settings).unwrap();
    let scan = h.full("scan_local_playlists", json!({})).await.unwrap();
    no_paths(&scan, &h);
    // The standard Music folder is scanned too: find ours by name.
    let file = scan["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["name"].as_str().is_some_and(|n| n.contains("mix")))
        .unwrap_or_else(|| panic!("{scan}"));
    let id = file["id"].as_str().unwrap().to_owned();
    assert_eq!(
        h.full(
            "import_local_playlist",
            json!({"playlistId":"feedfacefeedface"})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    let before = h.store().list_collections().unwrap().len();
    let dry = h
        .dry("import_local_playlist", json!({"playlistId":id}))
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(h.store().list_collections().unwrap().len(), before);
    let imported = h
        .full("import_local_playlist", json!({"playlistId":id}))
        .await
        .unwrap();
    no_paths(&imported, &h);
    assert_eq!(h.store().list_collections().unwrap().len(), before + 1);
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mirror_options_sync_and_hierarchy_preview_before_changing() {
    let h = Harness::start().await;
    // Keep the sync inside the fixture rather than the real Music folder.
    let music = h.dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    let mut settings = h.store().settings().unwrap();
    settings.music_directory = music.to_string_lossy().into_owned();
    settings.playlist_directories = vec![];
    h.store().save_settings(&settings).unwrap();
    let id = h.playlist_with_track().await;
    let view = h
        .full("get_playlist_mirror_options", json!({"collectionId":id}))
        .await
        .unwrap();
    let included = view["options"]["included"].as_bool().unwrap();
    let dry = h
        .dry(
            "set_playlist_mirror_options",
            json!({"collectionId":id,"options":{"included":!included}}),
        )
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(
        h.full("get_playlist_mirror_options", json!({"collectionId":id}))
            .await
            .unwrap()["options"]["included"],
        included
    );
    let set = h
        .full(
            "set_playlist_mirror_options",
            json!({"collectionId":id,"options":{"included":!included}}),
        )
        .await
        .unwrap();
    assert_eq!(set["options"]["included"], !included);
    assert_eq!(
        h.full("set_playlist_mirror_options", json!({"collectionId":id}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );

    let hist = h
        .full("get_history_mirror_options", json!({}))
        .await
        .unwrap();
    assert!(hist["recentDays"].is_null());
    assert_eq!(
        h.full(
            "set_history_mirror_options",
            json!({"options":{"recentDays":0}})
        )
        .await
        .is_err(),
        true
    );
    let set = h
        .full(
            "set_history_mirror_options",
            json!({"options":{"recentDays":30}}),
        )
        .await
        .unwrap();
    assert_eq!(set["recentDays"], 30);

    let dry = h.dry("sync_playlists", json!({})).await.unwrap();
    assert_eq!(dry["dryRun"], true);
    let status = h.full("sync_playlists", json!({})).await.unwrap();
    no_paths(&status, &h);
    // The listening history is restored under the key it is reported paused with.
    let resumed = h
        .full("resume_playlist_mirror", json!({"collectionId":"history"}))
        .await
        .unwrap();
    assert_eq!(resumed["resumed"], true);

    let current = h.full("get_playlist_hierarchy", json!({})).await.unwrap();
    let hierarchy = current.get("hierarchy").cloned().unwrap_or(current);
    let dry = h
        .dry("save_playlist_hierarchy", json!({"hierarchy":hierarchy}))
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    h.full("save_playlist_hierarchy", json!({"hierarchy":hierarchy}))
        .await
        .unwrap();
    assert_eq!(
        h.dry(
            "save_playlist_hierarchy",
            json!({"hierarchy":{"folders":"bad"}})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_bindings_list_and_write_sync_work_without_a_provider_session() {
    let h = Harness::start().await;
    let listed = h
        .full("list_remote_playlist_bindings", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["bindings"], json!([]));
    let dry = h
        .dry(
            "set_remote_playlist_write_sync_enabled",
            json!({"provider":"spotify","enabled":true}),
        )
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    let on = h
        .full(
            "set_remote_playlist_write_sync_enabled",
            json!({"provider":"spotify","enabled":true}),
        )
        .await
        .unwrap();
    assert!(on["enabled"].is_boolean());
    assert_eq!(
        h.full(
            "set_remote_playlist_write_sync_enabled",
            json!({"provider":"tidal","enabled":true})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test]
async fn a_playlist_file_sync_announces_only_what_it_changed() {
    let h = Harness::start().await;
    h.full("create_playlist", json!({"name":"Quiet"}))
        .await
        .unwrap();
    h.full("sync_playlists", json!({})).await.unwrap();
    let mut events = h.daemon.bus.subscribe(
        Some(h.daemon.bus.last_seq()),
        burrata_service::events::NameFilter::parse(Some("automation-library-changed")),
    );
    // A page without a folder watcher answers every announcement with another sync.
    for arguments in [json!({}), json!({"onlyChanges":true}), json!({})] {
        h.full("sync_playlists", arguments).await.unwrap();
    }
    let event = tokio::time::timeout(std::time::Duration::from_millis(300), events.next()).await;
    assert!(event.is_err(), "nothing changed");
}
