//! The window's local-file tools (group A) over the real wire, on made-up data.
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use burrata_service::discovery::read_window;
use reqwest::Client;
use serde_json::{json, Value};
use std::path::Path;

async fn daemon(data: &Path) -> RunningDaemon {
    let mut config = DaemonConfig::new(data.to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.window_access = true;
    start(config).await.unwrap()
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
