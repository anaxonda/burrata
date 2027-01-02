//! The window's local-file tools (group A) over the real wire, on made-up data.
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use burrata_service::discovery::read_window;
use reqwest::Client;
use serde_json::{json, Value};
use std::path::Path;

fn config(data: &Path) -> DaemonConfig {
    let mut config = DaemonConfig::new(data.to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.window_access = true;
    config
}

async fn daemon(data: &Path) -> RunningDaemon {
    start(config(data)).await.unwrap()
}

struct Window {
    http: Client,
    url: String,
    token: String,
}

impl Window {
    fn open(data: &Path) -> Self {
        let (url, value) = read_window(data).expect("the window's value");
        Self {
            http: Client::new(),
            url,
            token: value.expose().to_owned(),
        }
    }

    /// The whole reply of one call.
    async fn reply(&self, name: &str, arguments: Value) -> Value {
        self.http
            .post(format!("{}/v1/window/call", self.url))
            .bearer_auth(&self.token)
            .json(&json!({"name": name, "arguments": arguments}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn result(&self, name: &str, arguments: Value) -> Value {
        let reply = self.reply(name, arguments).await;
        assert_eq!(reply["isError"], false, "{name}: {reply}");
        reply["structuredContent"]["result"].clone()
    }
}

/// A made-up music folder with one playlist file, set as the library's.
fn music(daemon: &RunningDaemon, root: &Path) -> std::path::PathBuf {
    let music = root.join("music");
    std::fs::create_dir_all(&music).unwrap();
    let music = std::fs::canonicalize(music).unwrap();
    std::fs::write(music.join("one.wav"), b"made up").unwrap();
    std::fs::write(music.join("made-up.m3u8"), "#EXTM3U\none.wav\n").unwrap();
    let store = &daemon.service.ctx.store;
    let mut settings = store.settings().unwrap();
    settings.music_directory = music.to_string_lossy().into_owned();
    // The folder watcher has its own test; here it must not add anything.
    settings.playlist_mirroring_enabled = false;
    store.save_settings(&settings).unwrap();
    music
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_reads_jobs_files_and_playlists() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let daemon = daemon(&data).await;
    let music = music(&daemon, dir.path());
    let window = Window::open(&data);

    assert_eq!(window.result("list_jobs", json!({})).await, json!([]));
    assert_eq!(window.result("get_diagnostics", json!({})).await, json!([]));
    let path = music.join("one.wav").to_string_lossy().into_owned();
    for tool in ["list_assets_for_paths", "list_asset_presence_for_paths"] {
        assert_eq!(
            window.result(tool, json!({"paths": [path]})).await,
            json!([]),
            "{tool}"
        );
        let refused = window.reply(tool, json!({"paths": vec!["x"; 201]})).await;
        assert_eq!(refused["isError"], true, "{tool}: {refused}");
    }
    assert_eq!(
        window
            .result(
                "get_analysis_status_for_assets",
                json!({"assetIds": ["made-up-asset"]})
            )
            .await,
        json!([])
    );
    // The window gets paths; the same name asked by a tool credential does not.
    let scan = window.result("scan_local_playlists", json!({})).await;
    assert!(
        scan["files"][0]["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("made-up.m3u8")),
        "{scan}"
    );
    let tool: Value = window
        .http
        .post(format!("{}/v1/call", window.url))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"name": "scan_local_playlists", "arguments": {}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tool["isError"], false, "{tool}");
    let folder = music.to_string_lossy().into_owned();
    assert!(!tool.to_string().contains(&folder), "{tool}");
    assert!(tool["structuredContent"]["result"]["files"][0]["id"].is_string());
    daemon.shutdown().await;
}

/// Every file below the playlist copies folder, with its contents.
fn copies(music: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(music.join("Playlists"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_type().unwrap().is_file())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, std::fs::read(entry.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dj_file_another_app_changed_is_left_alone_until_the_window_chooses() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    // A phone's daemon has no folder watcher, which would write a second copy on its own.
    let mut config = config(&data);
    config.own_device_label = Some("Made-up phone".into());
    let daemon = start(config).await.unwrap();
    let music = music(&daemon, dir.path());
    let window = Window::open(&data);
    let list = daemon
        .service
        .ctx
        .store
        .create_collection("Made Up List")
        .unwrap();
    window
        .result(
            "set_playlist_mirror_options",
            json!({"collectionId": list.id, "options": {"included": false, "includeDjXml": true}}),
        )
        .await;
    let folder = music.join("Playlists");
    std::fs::create_dir_all(&folder).unwrap();
    let target = folder.join("Burrata iTunes Library.xml");
    std::fs::write(&target, b"another app's library").unwrap();
    let before = copies(&music);

    let asked = window.result("sync_playlists", json!({})).await;
    assert_eq!(asked["djConflict"], "Burrata iTunes Library.xml", "{asked}");
    assert_eq!(copies(&music), before);

    let kept = window
        .result("sync_playlists", json!({"djChoice": "keepBoth"}))
        .await;
    assert!(kept["djConflict"].is_null(), "{kept}");
    assert_eq!(std::fs::read(&target).unwrap(), b"another app's library");
    assert!(folder.join("Burrata iTunes Library (2).xml").is_file());

    let replaced = window
        .result("sync_playlists", json!({"djChoice": "replace"}))
        .await;
    assert!(replaced["djConflict"].is_null(), "{replaced}");
    assert_ne!(std::fs::read(&target).unwrap(), b"another app's library");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_for_the_window_watches_playlists_and_enriches_them() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let daemon = daemon(&data).await;
    let window = Window::open(&data);
    let mut running = false;
    for _ in 0..200 {
        running = window.result("playlist_watcher_running", json!({})).await == json!(true);
        if running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(running, "the watcher did not start");
    let status = window
        .result("get_playlist_enrichment_status", json!({}))
        .await;
    assert_eq!(status["enabled"], true, "{status}");
    let status = window
        .result("set_playlist_enrichment_enabled", json!({"enabled": false}))
        .await;
    assert_eq!(status["enabled"], false, "{status}");
    // Stopping does not sit out the watcher's five-second wait.
    let stopping = std::time::Instant::now();
    daemon.shutdown().await;
    assert!(stopping.elapsed() < std::time::Duration::from_secs(4));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_daemon_watches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir.path().join("data"));
    config.window_access = false;
    let daemon = start(config).await.unwrap();
    let ctx = &daemon.service.ctx;
    assert!(!ctx.local_files.as_ref().unwrap().playlist_watcher_running());
    assert!(ctx.playlist_enrichment.is_none());
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn imports_refuse_a_changed_file_and_deletions_need_their_preview() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let daemon = daemon(&data).await;
    let music = music(&daemon, dir.path());
    let window = Window::open(&data);
    let path = music.join("one.wav");

    // A seal that no longer fits: nothing is imported.
    let refused = window
        .reply(
            "apply_local_audio_import",
            json!({"seals": [{
                "path": path.to_string_lossy(),
                "sizeBytes": "1",
                "modifiedNs": null,
                "fileIdentity": "made-up",
            }]}),
        )
        .await;
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(window.result("count_assets", json!({})).await, json!(0));

    let entry = json!({"sessionId": "made-up-session"});
    let refused = window
        .reply("remove_playback_history_entry", entry.clone())
        .await;
    assert_eq!(refused["isError"], true, "{refused}");
    let preview = window
        .result(
            "remove_playback_history_entry",
            json!({"sessionId": "made-up-session", "dryRun": true}),
        )
        .await;
    let token = preview["planned"]["confirmationToken"].as_str().unwrap();
    assert_eq!(
        window
            .result(
                "remove_playback_history_entry",
                json!({"sessionId": "made-up-session", "confirmationToken": token}),
            )
            .await,
        json!(false)
    );

    assert_eq!(
        window
            .result("cancel_remote_read", json!({"requestId": "none"}))
            .await,
        json!(false)
    );
    window
        .result(
            "cancel_playback_resolution",
            json!({"requestGeneration": 3}),
        )
        .await;
    let report = window
        .result("export_playback_diagnostics", json!({}))
        .await;
    assert_eq!(report["report"]["diagnosticRevision"], 4, "{report}");
    assert!(!report["report"]
        .to_string()
        .contains(&*music.to_string_lossy()));
    daemon.shutdown().await;
}
