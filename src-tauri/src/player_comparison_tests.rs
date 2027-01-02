//! The same request to the app's own handlers and to the player's window route, on two copies of
//! a made-up library. Both answers (and the events of a write) must be equal once what differs by
//! nature is normalised. Design: `docs/specs/player-split-functions.md`.
//!
//! The app side is `AutomationService::service_ctx_local()` followed by `handlers::call`, which is
//! what a delegating command does. Tauri's mock app cannot host the concrete `TauriAppContext` and
//! `TauriWindowHost` (they name the real runtime), so the two traits behind them get test doubles.
use crate::{
    app_context::{AppContext, WindowHost},
    automation::AutomationService,
};
use burrata_core::{event_sink::EventSink, models::Track};
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use burrata_service::{
    discovery::read_window,
    events::{BusMessage, EventBus, NameFilter},
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

struct TestContext {
    events: Arc<EventBus>,
    data_dir: PathBuf,
}

impl AppContext for TestContext {
    fn events(&self) -> Arc<dyn EventSink> {
        self.events.clone()
    }
    fn app_data_dir(&self) -> Result<PathBuf, String> {
        Ok(self.data_dir.clone())
    }
    fn restart(&self) {
        panic!("no restart in a comparison")
    }
    fn allow_asset_file(&self, _: &Path) -> Result<(), String> {
        Ok(())
    }
    fn asset_file_allowed(&self, _: &Path) -> bool {
        false
    }
    fn visit_app_state(&self, _: &mut dyn FnMut(&crate::AppState)) -> bool {
        false
    }
}

struct NoWindow;

#[async_trait::async_trait]
impl WindowHost for NoWindow {
    fn main_window_available(&self) -> bool {
        false
    }
    fn main_window_is_maximized(&self) -> Result<bool, String> {
        Err("no window".into())
    }
    fn main_window_logical_size(&self) -> Result<Value, String> {
        Err("no window".into())
    }
    fn set_main_window_logical_size(&self, _: f64, _: f64) -> Result<(), String> {
        Err("no window".into())
    }
    fn set_main_window_maximized(&self, _: bool) -> Result<(), String> {
        Err("no window".into())
    }
    async fn capture_main_ui(&self) -> Result<Value, String> {
        Err("no window".into())
    }
    async fn start_artwork_probe(
        &self,
        _: Option<PathBuf>,
    ) -> crate::artwork_resource_probe::Observation {
        unimplemented!("no window to measure")
    }
}

async fn profile(root: &Path, window_access: bool) -> RunningDaemon {
    let mut config = DaemonConfig::new(root.join("data"));
    config.start_playback = false;
    config.window_access = window_access;
    config.use_memory_credentials();
    start(config).await.unwrap()
}

/// The made-up library, written the same way into both profiles.
fn seed(daemon: &RunningDaemon, root: &Path) {
    let store = &daemon.service.ctx.store;
    let music = root.join("music");
    std::fs::create_dir_all(&music).unwrap();
    let mut settings = store.settings().unwrap();
    settings.music_directory = music.to_string_lossy().into_owned();
    // Only the player watches the playlist folders here: with copies on, it would add
    // playlists of its own while the two sides are being compared.
    settings.playlist_mirroring_enabled = false;
    store.save_settings(&settings).unwrap();
    let playlist = music.join("made-up.m3u8");
    std::fs::write(&playlist, "#EXTM3U\none.wav\ntwo.wav\n").unwrap();
    // A fixed time: both copies of the library must report the same one.
    std::fs::File::options()
        .write(true)
        .open(&playlist)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        .unwrap();
    std::fs::write(music.join("import.wav"), silent_wav()).unwrap();
    for (id, title) in [("one", "First Song"), ("two", "Second Song")] {
        let path = music.join(format!("{id}.wav"));
        std::fs::write(&path, b"made up").unwrap();
        store
            .save_track(&Track {
                local_path: Some(path.to_string_lossy().into_owned()),
                ..made_up(id, title)
            })
            .unwrap();
    }
}

/// A local track as a caller sends it. Its details count as just fetched, so nothing is looked up.
fn made_up(id: &str, title: &str) -> Track {
    Track {
        id: format!("local:{id}"),
        provider: "local".into(),
        provider_id: id.into(),
        source_url: format!("https://example.test/{id}"),
        artist: "Made Up Artist".into(),
        title: title.into(),
        duration_seconds: Some(4.0),
        local_availability: "available".into(),
        date_added: Some(json!("2020-01-01T00:00:00+00:00")),
        provenance: json!({"detailsFetchedAt": chrono::Utc::now().to_rfc3339()}),
        ..Default::default()
    }
}

/// A tenth of a second of silence.
fn silent_wav() -> Vec<u8> {
    let data = 1600_u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + data).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16_u32.to_le_bytes());
    for field in [1_u16, 1] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.extend(8000_u32.to_le_bytes());
    bytes.extend(16000_u32.to_le_bytes());
    for field in [2_u16, 16] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.extend(b"data");
    bytes.extend(data.to_le_bytes());
    bytes.resize(bytes.len() + data as usize, 0);
    bytes
}

/// `$LIB` in a case's arguments names a file of the side that is asked.
fn in_profile(value: &Value, root: &Path) -> Value {
    match value {
        Value::Object(object) => object
            .iter()
            .map(|(key, child)| (key.clone(), in_profile(child, root)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(items) => items.iter().map(|child| in_profile(child, root)).collect(),
        Value::String(text) => match text.strip_prefix("$LIB/") {
            Some(rest) => root.join(rest).to_string_lossy().into_owned().into(),
            None => value.clone(),
        },
        _ => value.clone(),
    }
}

/// `$LIB` for the profile's own folder, times and build facts dropped, generated ids numbered by
/// first appearance. A track added while the test ran (an import) was added at another moment on
/// each side: its `dateAdded` must be a time since `started`. Everything else, including which
/// keys exist, must match.
fn normalise(
    value: &mut Value,
    root: &str,
    ids: &mut Vec<String>,
    started: chrono::DateTime<chrono::Utc>,
) {
    match value {
        Value::Object(object) => {
            object.retain(|key, _| {
                !(key.ends_with("At")
                    || key.ends_with("AtUnixMs")
                    || key.starts_with("elapsed")
                    || matches!(
                        key.as_str(),
                        "at" | "revision"
                            | "queueRevision"
                            | "generation"
                            | "seq"
                            | "version"
                            | "buildId"
                    ))
            });
            if let Some(added) = object.get_mut("dateAdded") {
                if added
                    .as_str()
                    .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                    .is_some_and(|time| time >= started)
                {
                    *added = json!("$DURING_THE_TEST");
                }
            }
            for child in object.values_mut() {
                normalise(child, root, ids, started);
            }
        }
        Value::Array(items) => {
            for child in items {
                normalise(child, root, ids, started);
            }
        }
        Value::String(text) => {
            *text = text.replace(root, "$LIB");
            if uuid::Uuid::parse_str(text).is_ok() {
                let at = ids.iter().position(|id| id == text).unwrap_or_else(|| {
                    ids.push(text.clone());
                    ids.len() - 1
                });
                *text = format!("$ID{at}");
            }
        }
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_gets_the_answers_the_app_gets() {
    let started = chrono::Utc::now();
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (app_root, player_root) = (root.join("app"), root.join("player"));
    // The app's parts are taken from a second, windowless player so they are wired alike.
    let parts = profile(&app_root, false).await;
    let player = profile(&player_root, true).await;
    seed(&parts, &app_root);
    seed(&player, &player_root);

    let events = EventBus::new(None);
    let ctx = &parts.service.ctx;
    let app = AutomationService::new(
        Arc::new(NoWindow),
        Arc::new(TestContext {
            events: events.clone(),
            data_dir: app_root.join("data"),
        }),
        ctx.store.clone(),
        ctx.acquisition.clone(),
        ctx.artists.clone(),
        ctx.connections.clone(),
        ctx.analysis.clone(),
        ctx.history.clone(),
        app_root.join("data"),
    );

    // The window's native side reads these two from the player's file.
    let (url, credential) = read_window(&player_root.join("data")).unwrap();
    let token = credential.expose().to_owned();
    let http = reqwest::Client::new();
    let mut app_events = events.subscribe(None, NameFilter::parse(None));
    let mut player_events = http
        .get(format!("{url}/v1/window/events"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .bytes_stream();

    // Nine reads and writes in order, then the write that is checked for its event. A write is
    // followed by the read that shows its effect.
    // An imported file's track is named by the hash of its bytes.
    let imported_id = format!(
        "local:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(silent_wav())
    );
    let cases = [
        ("count_assets", json!({})),
        ("list_assets", json!({})),
        ("get_settings", json!({})),
        (
            "ui_list_tracks_page",
            json!({"view": "library", "limit": 50, "offset": 0}),
        ),
        ("get_track_details", json!({"track": made_up("one", "One")})),
        ("list_favorite_track_ids", json!({})),
        ("list_radio_stations", json!({})),
        ("create_collection", json!({"name": "Made Up List"})),
        ("list_collections", json!({})),
        (
            "set_favorite",
            json!({"track": made_up("two", "Two"), "value": true}),
        ),
        // Window-only tools, group A.
        ("list_jobs", json!({})),
        ("get_diagnostics", json!({})),
        ("scan_local_playlists", json!({})),
        (
            "list_assets_for_paths",
            json!({"paths": ["$LIB/music/one.wav"]}),
        ),
        (
            "get_analysis_status_for_assets",
            json!({"assetIds": ["made-up-asset"]}),
        ),
        (
            "import_local_file",
            json!({"path": "$LIB/music/import.wav"}),
        ),
        ("get_tracks", json!({"ids": [imported_id]})),
    ];
    let mut differences = Vec::new();
    for (tool, arguments) in cases {
        let mut app_answer = burrata_service::handlers::call(
            &app.service_ctx_local(),
            tool,
            in_profile(&arguments, &app_root),
        )
        .await
        .unwrap_or_else(|error| json!({"error": error.code.as_str()}));
        let reply: Value = http
            .post(format!("{url}/v1/window/call"))
            .bearer_auth(&token)
            .json(&json!({"name": tool, "arguments": in_profile(&arguments, &player_root)}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["isError"], false, "{tool}: {reply}");
        let mut player_answer = reply["structuredContent"]["result"].clone();
        normalise(
            &mut app_answer,
            &app_root.to_string_lossy(),
            &mut Vec::new(),
            started,
        );
        normalise(
            &mut player_answer,
            &player_root.to_string_lossy(),
            &mut Vec::new(),
            started,
        );
        if app_answer != player_answer {
            differences.push(format!(
                "{tool}\n app:    {app_answer}\n player: {player_answer}"
            ));
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));

    // The assistant switches: the app's own answer and the player's, before and after a change.
    for change in [None, Some((false, true, true))] {
        let (tool, arguments) = match change {
            None => ("get_automation_status", json!({})),
            Some((control, manage, ui_control)) => {
                app.set_permission_values(control, manage, Some(ui_control))
                    .unwrap();
                (
                    "set_automation_permissions",
                    json!({"control":control,"manage":manage,"uiControl":ui_control}),
                )
            }
        };
        let reply: Value = http
            .post(format!("{url}/v1/window/call"))
            .bearer_auth(&token)
            .json(&json!({"name": tool, "arguments": arguments}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["isError"], false, "{tool}: {reply}");
        assert_eq!(
            reply["structuredContent"]["result"]["permissions"],
            app.status()["permissions"],
            "{tool}"
        );
    }

    // Events of the writes: the same names on both sides.
    let mut app_names = BTreeSet::new();
    while let Ok(Some(message)) =
        tokio::time::timeout(Duration::from_millis(500), app_events.next()).await
    {
        if let BusMessage::Event(event) = message {
            app_names.insert(event.name.clone());
        }
    }
    let mut text = String::new();
    while let Ok(Some(chunk)) =
        tokio::time::timeout(Duration::from_millis(500), player_events.next()).await
    {
        text.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
    }
    let player_names: BTreeSet<String> = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|event| event["name"].as_str().map(str::to_owned))
        .collect();
    assert!(!app_names.is_empty(), "no write raised an event");
    assert!(
        app_names.is_subset(&player_names),
        "app {app_names:?}, player {player_names:?}"
    );
    parts.shutdown().await;
    player.shutdown().await;
}
