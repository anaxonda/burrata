//! Connector tests against fake Lidarr and Jellyfin HTTP servers.
use super::*;
use crate::handlers::lidarr::{album_status_value, save, status_value};
use axum::{body::Body, extract::State, http::Request, response::IntoResponse, Router};
use burrata_core::event_sink::EventSink;
use burrata_providers::connections::{ConnectionManager, CredentialStore};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

const LIDARR_KEY: &str = "lidarr-secret-key-123";
const JELLY_KEY: &str = "jellyfin-secret-key-456";

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    query: String,
    key: Option<String>,
    body: Value,
}

type Responder = Arc<dyn Fn(&Seen, usize) -> (u16, Value) + Send + Sync>;

#[derive(Clone)]
struct Fake {
    seen: Arc<Mutex<Vec<Seen>>>,
    responder: Responder,
}

async fn handle(State(fake): State<Fake>, request: Request<Body>) -> impl IntoResponse {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    let key = parts
        .headers
        .get("x-api-key")
        .or_else(|| parts.headers.get("x-emby-token"))
        .map(|v| v.to_str().unwrap().to_owned());
    let seen = Seen {
        method: parts.method.to_string(),
        path: parts.uri.path().to_owned(),
        query: parts.uri.query().unwrap_or("").to_owned(),
        key,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    };
    // Folder-visibility checks made when settings are saved are not part of
    // the import conversation the tests assert on.
    if seen.path == "/api/v1/filesystem" {
        let (status, value) = (fake.responder)(&seen, 0);
        return (
            axum::http::StatusCode::from_u16(status).unwrap(),
            axum::Json(value),
        );
    }
    let index = {
        let mut all = fake.seen.lock().unwrap();
        all.push(seen.clone());
        all.iter()
            .filter(|s| s.method == seen.method && s.path == seen.path)
            .count()
            - 1
    };
    let (status, value) = (fake.responder)(&seen, index);
    (
        axum::http::StatusCode::from_u16(status).unwrap(),
        axum::Json(value),
    )
}

async fn serve(responder: Responder) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().fallback(handle).with_state(Fake {
        seen: seen.clone(),
        responder,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

/// Lidarr that accepts the scan and reports `states` for the command in turn.
fn lidarr(states: Vec<(&'static str, Option<&'static str>)>) -> Responder {
    Arc::new(
        move |seen, index| match (seen.method.as_str(), seen.path.as_str()) {
            ("POST", "/api/v1/command") => (201, json!({"id": 7})),
            ("GET", "/api/v1/command/7") => {
                let (status, message) = states[index.min(states.len() - 1)];
                (200, json!({"id": 7, "status": status, "message": message}))
            }
            ("GET", "/api/v1/album") => (
                200,
                json!([{"id": 3, "title": "Alb", "monitored": true,
                "artist": {"artistName": "Art"},
                "statistics": {"totalTrackCount": 2, "trackFileCount": 2}}]),
            ),
            ("GET", "/api/v1/trackfile") => (
                200,
                json!([{"path": "/music/Art/Alb/01.flac"}, {"path": "/music/Art/Alb/02.flac"}]),
            ),
            ("GET", "/api/v1/system/status") => (200, json!({"version": "2.4.0.1"})),
            ("GET", "/api/v1/rootfolder") => (
                200,
                json!([{"path": "/music", "freeSpace": 5, "accessible": true}]),
            ),
            _ => (404, json!({})),
        },
    )
}

/// The scan request among everything the fake Lidarr saw.
fn command_post(seen: &Arc<Mutex<Vec<Seen>>>) -> Seen {
    seen.lock()
        .unwrap()
        .iter()
        .find(|s| s.method == "POST" && s.path == "/api/v1/command")
        .cloned()
        .expect("a scan was requested")
}

fn jellyfin(updated_ok: bool) -> Responder {
    Arc::new(move |seen, _| match seen.path.as_str() {
        "/Library/Media/Updated" if updated_ok => (204, Value::Null),
        "/Library/Refresh" => (204, Value::Null),
        _ => (500, json!({})),
    })
}

#[derive(Default)]
struct MemoryKeyring(Mutex<HashMap<String, String>>);
impl CredentialStore for MemoryKeyring {
    fn get(&self, p: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(p).cloned())
    }
    fn set(&self, p: &str, s: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(p.into(), s.into());
        Ok(())
    }
    fn delete(&self, p: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(p);
        Ok(())
    }
}

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);
impl EventSink for Events {
    fn emit_json(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.into(), payload));
    }
}

struct Env {
    dir: PathBuf,
    store: Arc<Store>,
    connections: Arc<ConnectionManager>,
    keyring: Arc<MemoryKeyring>,
    events: Arc<Events>,
}

fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("burrata-lc-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(
        Store::open(
            &dir.join("library.sqlite"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap(),
    );
    store.enable_download_imports().unwrap();
    let keyring = Arc::new(MemoryKeyring::default());
    Env {
        dir,
        connections: Arc::new(ConnectionManager::with_keyring(
            store.clone(),
            keyring.clone(),
        )),
        store,
        keyring,
        events: Arc::new(Events::default()),
    }
}

impl Env {
    fn reopen(&mut self) {
        self.store = Arc::new(
            Store::open(
                &self.dir.join("library.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        self.store.enable_download_imports().unwrap();
        self.connections = Arc::new(ConnectionManager::with_keyring(
            self.store.clone(),
            self.keyring.clone(),
        ));
    }

    async fn configure(&self, lidarr: Option<&str>, jelly: Option<&str>, extras: &str, mode: &str) {
        let settings = json!({
            "lidarr": {"enabled": lidarr.is_some(), "url": lidarr.unwrap_or(""),
                "importMode": mode, "stagingFolder": self.dir.join("stage")},
            "jellyfin": {"enabled": jelly.is_some(), "url": jelly.unwrap_or("")},
            "extrasFolder": extras,
        });
        save(
            &self.store,
            &self.connections,
            &json!({"settings": settings, "lidarrApiKey": LIDARR_KEY, "jellyfinApiKey": JELLY_KEY}),
        )
        .await
        .unwrap();
    }

    fn connector(&self) -> LibraryConnector {
        LibraryConnector::new(
            self.store.clone(),
            self.connections.clone(),
            self.events.clone(),
        )
        .with_poll(PollConfig {
            interval: Duration::from_millis(5),
            timeout: Duration::from_millis(200),
        })
    }

    fn statuses(&self) -> Vec<String> {
        self.events
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name == STATUS_EVENT)
            .map(|(_, p)| p["status"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn album_event(dir: &std::path::Path) -> PostDownloadEvent {
    let folder = dir.join("stage/Art/Alb");
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["01.flac", "02.flac"] {
        if !folder.join(name).exists() {
            std::fs::write(folder.join(name), name).unwrap();
        }
    }
    PostDownloadEvent {
        manual_import: false,
        job_ids: vec!["job-1".into(), "job-x".into()],
        job_id: "job-1".into(),
        paths: vec![
            dir.join("stage/Art/Alb/01.flac"),
            dir.join("stage/Art/Alb/02.flac"),
        ],
        kind: DownloadKind::Album,
        album: AlbumMeta {
            artist: Some("Art".into()),
            album: Some("Alb".into()),
            musicbrainz_release_group_id: Some("rg-1".into()),
        },
    }
}

fn assert_no_secrets(env: &Env, extra: &str) {
    let events = format!("{:?}", env.events.0.lock().unwrap());
    for secret in [LIDARR_KEY, JELLY_KEY] {
        assert!(!events.contains(secret));
        assert!(!extra.contains(secret));
    }
}

fn assert_stage_cleanup(scan: &std::path::Path, outcome: &PostDownloadOutcome) {
    if cfg!(unix) {
        assert!(!scan.exists());
    } else {
        assert!(scan.join("01.flac").is_file());
        assert!(scan.join("02.flac").is_file());
        assert!(outcome
            .message
            .as_deref()
            .is_some_and(|message| message.contains("Unverified handoff files retained")));
    }
}

#[tokio::test]
async fn album_is_scanned_privately_and_jellyfin_gets_one_refresh() {
    let env = env();
    let (lurl, lseen) = serve(lidarr(vec![
        ("queued", None),
        ("started", None),
        ("completed", None),
    ]))
    .await;
    let (jurl, jseen) = serve(jellyfin(true)).await;
    env.configure(Some(&lurl), Some(&jurl), "", "copy").await;
    let event = album_event(&env.dir);
    let outcome = env.connector().on_download_finished(event).await;

    assert_eq!(outcome.status, ImportStatus::Failed, "{outcome:?}");
    assert_eq!(outcome.jellyfin, "notifiedFullRefresh");
    assert_eq!(env.statuses(), ["importing", "failed"]);
    let lseen = lseen.lock().unwrap();
    let post = lseen.iter().find(|s| s.path == "/api/v1/command").unwrap();
    assert_eq!(post.method, "POST");
    assert_eq!(post.path, "/api/v1/command");
    assert_eq!(post.key.as_deref(), Some(LIDARR_KEY));
    assert_eq!(post.body["name"], "DownloadedAlbumsScan");
    assert_eq!(post.body["importMode"], "Copy");
    let scan = PathBuf::from(post.body["path"].as_str().unwrap());
    assert!(scan.starts_with(env.dir.join("stage")));
    assert_ne!(scan, env.dir.join("stage/Art/Alb"));
    assert_stage_cleanup(&scan, &outcome);
    let polls = lseen
        .iter()
        .filter(|s| s.path == "/api/v1/command/7")
        .count();
    assert_eq!(polls, 3);
    assert!(lseen
        .iter()
        .any(|s| s.path == "/api/v1/album" && s.query == "foreignAlbumId=rg-1"));
    let jseen = jseen.lock().unwrap();
    assert_eq!(jseen.len(), 1);
    assert_eq!(jseen[0].path, "/Library/Refresh");
    assert_eq!(jseen[0].key.as_deref(), Some(JELLY_KEY));
    assert_no_secrets(&env, &serde_json::to_string(&outcome).unwrap());
}

#[tokio::test]
async fn an_incomplete_album_is_offered_and_imported_only_on_request() {
    let env = env();
    let base = lidarr(vec![("completed", None)]);
    let responder: Responder = Arc::new(move |seen, index| {
        if seen.method == "GET" && seen.path == "/api/v1/manualimport" {
            let item = |name: &str, track: u64| {
                json!({
                    "path": format!("{}/{name}", seen.query.split('&').next().unwrap_or("")),
                    "artist": {"id": 3}, "album": {"id": 1}, "albumReleaseId": 9,
                    "tracks": [{"id": track}], "quality": {"quality": {"id": 2}},
                    "rejections": [{"reason": "Has missing tracks", "type": "permanent"}],
                })
            };
            return (200, json!([item("01.flac", 11), item("02.flac", 12)]));
        }
        base(seen, index)
    });
    let (lurl, lseen) = serve(responder).await;
    env.configure(Some(&lurl), None, "", "copy").await;
    let event = album_event(&env.dir);
    register(&env, "job-1", "one", &event.paths[0]);
    register(&env, "job-x", "two", &event.paths[1]);

    let first = env.connector().on_download_finished(event.clone()).await;
    assert_eq!(first.status, ImportStatus::Failed, "{first:?}");
    assert!(first
        .message
        .as_deref()
        .unwrap_or_default()
        .contains("can be imported on request"));
    {
        let seen = lseen.lock().unwrap();
        let commands: Vec<_> = seen
            .iter()
            .filter(|s| s.method == "POST" && s.path == "/api/v1/command")
            .collect();
        assert_eq!(commands.len(), 1, "nothing is imported without the choice");
        assert_eq!(commands[0].body["name"], "DownloadedAlbumsScan");
    }
    let row = env.store.download_import("job-1").unwrap().unwrap();
    let manifest: Value = serde_json::from_str(
        &env.store
            .download_handoff(row["attempt"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["partial"], 2);

    let mut chosen = event;
    chosen.manual_import = true;
    let second = env.connector().on_download_finished(chosen).await;
    assert_eq!(
        second.status,
        ImportStatus::Failed,
        "the mock imports nothing: {second:?}"
    );
    let seen = lseen.lock().unwrap();
    let import = seen
        .iter()
        .find(|s| s.method == "POST" && s.body["name"] == "ManualImport")
        .expect("the chosen import is submitted");
    assert_eq!(import.body["importMode"], "Copy");
    let files = import.body["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["artistId"], 3);
    assert_eq!(files[0]["albumReleaseId"], 9);
    assert_eq!(files[1]["trackIds"], json!([12]));
}

#[tokio::test]
async fn a_missing_release_group_is_found_from_lidarrs_own_album_metadata() {
    let env = env();
    let base = lidarr(vec![("completed", None)]);
    let responder: Responder = Arc::new(move |seen, index| {
        if seen.path == "/api/v1/album/lookup" {
            return (
                200,
                json!([
                    {"id": 0, "title": "Alb", "foreignAlbumId": "not-held"},
                    {"id": 3, "title": "Other", "foreignAlbumId": "rg-other"},
                    {"id": 3, "title": "Alb", "foreignAlbumId": "rg-9", "monitored": true,
                     "artist": {"artistName": "Art"}}
                ]),
            );
        }
        base(seen, index)
    });
    let (lurl, lseen) = serve(responder).await;
    let (jurl, _jseen) = serve(jellyfin(true)).await;
    env.configure(Some(&lurl), Some(&jurl), "", "copy").await;
    let mut event = album_event(&env.dir);
    event.album.musicbrainz_release_group_id = None;
    let outcome = env.connector().on_download_finished(event).await;

    assert_eq!(outcome.status, ImportStatus::Failed, "{outcome:?}");
    let lseen = lseen.lock().unwrap();
    let lookup = lseen
        .iter()
        .find(|s| s.path == "/api/v1/album/lookup")
        .expect("Lidarr was asked for the album");
    assert!(lookup.query.contains("term=Art"), "{}", lookup.query);
    assert!(lseen
        .iter()
        .any(|s| s.path == "/api/v1/album" && s.query == "foreignAlbumId=rg-9"));
}

#[tokio::test]
async fn an_album_lidarr_does_not_hold_is_added_monitored_before_the_scan() {
    let env = env();
    let base = lidarr(vec![("completed", None)]);
    let responder: Responder =
        Arc::new(
            move |seen, index| match (seen.method.as_str(), seen.path.as_str()) {
                ("GET", "/api/v1/album") if index == 0 => (200, json!([])),
                ("GET", "/api/v1/album/lookup") => (
                    200,
                    json!([{"id": 0, "title": "Alb", "foreignAlbumId": "rg-1",
                    "artist": {"artistName": "Art", "foreignArtistId": "ar-1"}}]),
                ),
                ("GET", "/api/v1/rootfolder") => (
                    200,
                    json!([{"path": "/music", "accessible": true, "defaultQualityProfileId": 4,
                    "defaultMetadataProfileId": 2}]),
                ),
                ("POST", "/api/v1/album") => (201, json!({"id": 9})),
                _ => base(seen, index),
            },
        );
    let (lurl, lseen) = serve(responder).await;
    let (jurl, _jseen) = serve(jellyfin(true)).await;
    env.configure(Some(&lurl), Some(&jurl), "", "copy").await;
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.status, ImportStatus::Failed, "{outcome:?}");
    let lseen = lseen.lock().unwrap();
    let added = lseen
        .iter()
        .position(|s| s.method == "POST" && s.path == "/api/v1/album")
        .expect("the missing album was added to Lidarr");
    let scan = lseen
        .iter()
        .position(|s| s.method == "POST" && s.path == "/api/v1/command")
        .expect("the scan ran");
    assert!(added < scan, "the album is added before the scan");
    let body = &lseen[added].body;
    assert_eq!(body["monitored"], true);
    assert_eq!(body["addOptions"]["searchForNewAlbum"], false);
    assert_eq!(body["artist"]["rootFolderPath"], "/music");
    assert_eq!(body["artist"]["qualityProfileId"], 4);
    assert_eq!(body["artist"]["metadataProfileId"], 2);
    assert_eq!(body["artist"]["addOptions"]["monitor"], "none");
    assert_eq!(lseen[added].key.as_deref(), Some(LIDARR_KEY));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn move_mode_only_sends_copy() {
    let env = env();
    let (lurl, lseen) = serve(lidarr(vec![("completed", None)])).await;
    env.configure(Some(&lurl), None, "", "move").await;
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.status, ImportStatus::Failed);
    assert_eq!(outcome.jellyfin, "disabled");
    assert_eq!(command_post(&lseen).body["importMode"], "Copy");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_lidarr_command_is_a_clear_failed_status_and_jellyfin_is_not_called() {
    let env = env();
    let (lurl, _) = serve(lidarr(vec![
        ("started", None),
        ("failed", Some("No matching album found")),
    ]))
    .await;
    let (jurl, jseen) = serve(jellyfin(true)).await;
    env.configure(Some(&lurl), Some(&jurl), "", "move").await;
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.status, ImportStatus::Failed);
    let message = outcome.message.clone().unwrap();
    assert!(message.contains("Lidarr import failed"), "{message}");
    assert!(message.contains("No matching album found"));
    assert_eq!(env.statuses(), ["importing", "failed"]);
    assert!(jseen.lock().unwrap().is_empty());
    assert_no_secrets(&env, &message);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_command_that_never_finishes_times_out_as_failed() {
    let env = env();
    let (lurl, _) = serve(lidarr(vec![("started", None)])).await;
    env.configure(Some(&lurl), None, "", "move").await;
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.status, ImportStatus::Failed);
    assert!(outcome.message.unwrap().contains("did not finish in time"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn bad_lidarr_key_is_reported_without_the_key() {
    let env = env();
    let (lurl, _) = serve(Arc::new(|_, _| (401, json!({})))).await;
    env.configure(Some(&lurl), None, "", "move").await;
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.status, ImportStatus::Failed);
    let message = outcome.message.unwrap();
    assert!(message.contains("rejected the API key"), "{message}");
    assert_no_secrets(&env, &message);
}

#[tokio::test]
async fn disabled_connectors_make_no_calls_and_emit_nothing() {
    let env = env();
    let (lurl, lseen) = serve(lidarr(vec![("completed", None)])).await;
    let (jurl, jseen) = serve(jellyfin(true)).await;
    env.configure(None, None, "", "move").await;
    // URLs saved but both switched off.
    let _ = (&lurl, &jurl);
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.status, ImportStatus::Skipped);
    assert!(env.statuses().is_empty());
    assert!(lseen.lock().unwrap().is_empty());
    assert!(jseen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn loose_tracks_go_to_the_extras_folder_not_lidarr() {
    let env = env();
    let (lurl, lseen) = serve(lidarr(vec![("completed", None)])).await;
    let (jurl, jseen) = serve(jellyfin(true)).await;
    let extras = env.dir.join("extras");
    env.configure(Some(&lurl), Some(&jurl), extras.to_str().unwrap(), "copy")
        .await;
    let source = env.dir.join("stage/Art/Single/song.flac");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"audio").unwrap();
    let event = PostDownloadEvent {
        manual_import: false,
        job_ids: vec![],
        job_id: "job-2".into(),
        paths: vec![source.clone()],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    let outcome = env.connector().on_download_finished(event).await;
    assert_eq!(outcome.status, ImportStatus::Available, "{outcome:?}");
    let target = extras.join("Art/Single/song.flac");
    assert_eq!(std::fs::read(&target).unwrap(), b"audio");
    assert!(source.exists(), "copy mode keeps the source");
    assert_eq!(outcome.library_paths, vec![target.clone()]);
    assert!(lseen.lock().unwrap().is_empty());
    let jseen = jseen.lock().unwrap();
    assert_eq!(jseen[0].path, "/Library/Refresh");
    assert_eq!(env.statuses(), ["importing", "available"]);
}

#[tokio::test]
async fn tracks_without_an_extras_folder_are_left_alone() {
    let env = env();
    let (lurl, lseen) = serve(lidarr(vec![("completed", None)])).await;
    env.configure(Some(&lurl), None, "", "move").await;
    let event = PostDownloadEvent {
        manual_import: false,
        job_ids: vec![],
        job_id: "j".into(),
        paths: vec![env.dir.join("stage/x.flac")],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    let outcome = env.connector().on_download_finished(event).await;
    assert_eq!(outcome.status, ImportStatus::Skipped);
    assert!(lseen.lock().unwrap().is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn jellyfin_falls_back_to_a_full_refresh_and_reports_failure() {
    let env = env();
    let (lurl, _) = serve(lidarr(vec![("completed", None)])).await;
    let (jurl, jseen) = serve(jellyfin(false)).await;
    env.configure(Some(&lurl), Some(&jurl), "", "move").await;
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.status, ImportStatus::Failed);
    assert_eq!(outcome.jellyfin, "notifiedFullRefresh");
    let paths: Vec<String> = jseen
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.path.clone())
        .collect();
    assert_eq!(paths, ["/Library/Refresh"]);

    // Both endpoints failing is reported, files stay imported.
    let (jurl, _) = serve(Arc::new(|_, _| (500, json!({})))).await;
    env.configure(Some(&lurl), Some(&jurl), "", "move").await;
    let outcome = env
        .connector()
        .on_download_finished(album_event(&env.dir))
        .await;
    assert_eq!(outcome.jellyfin, "failed");
    assert!(outcome
        .message
        .unwrap()
        .contains("Jellyfin returned HTTP 500"));
}

#[tokio::test]
async fn tools_save_dry_run_status_and_album_lookup_never_echo_keys() {
    let env = env();
    let (lurl, _) = serve(lidarr(vec![("completed", None)])).await;
    let args = json!({
        "settings": {"lidarr": {"enabled": true, "url": lurl, "importMode": "copy"}},
        "lidarrApiKey": LIDARR_KEY,
    });
    let mut dry = args.clone();
    dry["dryRun"] = json!(true);
    let planned = save(&env.store, &env.connections, &dry).await.unwrap();
    assert_eq!(planned["dryRun"], true);
    assert_eq!(planned["planned"]["credentials"][0]["action"], "set");
    assert!(!planned.to_string().contains(LIDARR_KEY));
    assert!(!load_settings(&env.store).unwrap().lidarr.enabled);
    assert!(env.keyring.0.lock().unwrap().is_empty());

    let saved = save(&env.store, &env.connections, &args).await.unwrap();
    assert!(!saved.to_string().contains(LIDARR_KEY));
    assert_eq!(saved["lidarrCredential"]["present"], true);
    assert_eq!(saved["settings"]["lidarr"]["importMode"], "copy");
    assert_eq!(
        env.keyring.0.lock().unwrap().get("lidarr").unwrap(),
        LIDARR_KEY
    );

    let status = status_value(&env.store, &env.connections).await.unwrap();
    assert_eq!(status["lidarr"]["version"], "2.4.0.1");
    assert_eq!(status["lidarr"]["rootFolders"][0]["path"], "/music");
    assert!(!status.to_string().contains(LIDARR_KEY));

    let album = album_status_value(
        &env.store,
        &env.connections,
        &json!({"releaseGroupId": "rg-1"}),
    )
    .await
    .unwrap();
    assert_eq!(album["album"]["inLidarr"], true);
    assert_eq!(album["album"]["wanted"], false);
    assert_eq!(album["album"]["trackFileCount"], 2);

    // Bad input is rejected before anything is written.
    for bad in [
        json!({"settings": {"lidarr": {"url": "ftp://x"}}}),
        json!({"settings": {"lidarr": {"enabled": true, "url": "http://u:p@host"}}}),
        json!({"settings": {"nope": 1}}),
        json!({"settings": {"extrasFolder": "relative/path"}}),
        json!({"settings": {"lidarr": {"importMode": "delete"}}}),
        json!({"lidarrApiKey": 5}),
    ] {
        assert!(
            save(&env.store, &env.connections, &bad).await.is_err(),
            "{bad}"
        );
    }
}

#[test]
fn credential_names_are_registered_for_reset() {
    let env = env();
    env.connections
        .set_credential("lidarr", "a", false)
        .unwrap();
    env.connections
        .set_credential("jellyfin_notify", "b", false)
        .unwrap();
    assert_eq!(
        env.connections.credential("lidarr").unwrap().as_deref(),
        Some("a")
    );
}

#[test]
fn path_mapping_uses_the_longest_server_prefix_and_passes_other_paths_through() {
    let lidarr = LidarrSettings {
        path_map: vec![
            PathMapping {
                local: "/srv/data/media".into(),
                remote: "/media".into(),
            },
            PathMapping {
                local: "/srv/data/media/downloads".into(),
                remote: "/dl/".into(),
            },
        ],
        ..LidarrSettings::default()
    };
    let map = |p: &str| lidarr.to_lidarr_path(std::path::Path::new(p));
    assert_eq!(map("/srv/data/media/music/A/B"), "/media/music/A/B");
    assert_eq!(map("/srv/data/media/downloads/burrata/A"), "/dl/burrata/A");
    assert_eq!(map("/srv/data/media/downloads"), "/dl");
    assert_eq!(map("/srv/data/mediax/A"), "/srv/data/mediax/A");
    assert_eq!(map("/elsewhere/A"), "/elsewhere/A");
    let mut settings = ConnectorSettings::default();
    settings.lidarr.path_map = vec![PathMapping {
        local: "relative".into(),
        remote: "/m".into(),
    }];
    assert!(validate_settings(&settings).is_err());
    settings.lidarr.path_map = vec![PathMapping {
        local: "/a".into(),
        remote: "m".into(),
    }];
    assert!(validate_settings(&settings).is_err());
}

/// Lidarr that sees only `visible` folders and accepts scans.
fn lidarr_with_folders(visible: &'static [&'static str]) -> Responder {
    let base = lidarr(vec![("completed", None)]);
    Arc::new(move |seen, index| {
        if seen.path == "/api/v1/filesystem" {
            let wanted = seen
                .query
                .split('&')
                .find_map(|kv| kv.strip_prefix("path="))
                .unwrap_or("");
            let wanted = wanted.replace("%2F", "/");
            let dirs: Vec<Value> = visible
                .iter()
                .filter(|v| {
                    let parent = v
                        .trim_end_matches('/')
                        .rsplit_once('/')
                        .map(|(p, _)| if p.is_empty() { "/" } else { p })
                        .unwrap_or("/");
                    parent == wanted
                })
                .map(|v| json!({"type": "folder", "path": v}))
                .collect();
            return (
                200,
                json!({"parent": "/", "directories": dirs, "files": []}),
            );
        }
        base(seen, index)
    })
}

#[tokio::test]
async fn the_scan_gets_the_lidarr_path_and_a_foreign_album_is_staged_then_cleaned() {
    let env = env();
    let (lurl, lseen) = serve(lidarr_with_folders(&["/media/downloads"])).await;
    // The daemon's library is not visible to Lidarr: files are copied into
    // the staging folder, which Lidarr sees as /media/downloads/burrata.
    let library = env.dir.join("library/Art/Alb");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(library.join("01.flac"), b"a").unwrap();
    std::fs::write(library.join("02.flac"), b"b").unwrap();
    let stage = env.dir.join("share/burrata");
    std::fs::create_dir_all(&stage).unwrap();
    save(
        &env.store,
        &env.connections,
        &json!({"settings": {
            "lidarr": {"enabled": true, "url": lurl, "importMode": "copy",
                "stagingFolder": stage,
                "pathMap": [{"local": env.dir.join("share"), "remote": "/media/downloads"}]}},
            "lidarrApiKey": LIDARR_KEY}),
    )
    .await
    .unwrap();
    let mut event = album_event(&env.dir);
    event.paths = vec![library.join("01.flac"), library.join("02.flac")];
    let outcome = env.connector().on_download_finished(event).await;
    assert_eq!(outcome.status, ImportStatus::Failed, "{outcome:?}");
    let seen = lseen.lock().unwrap();
    let post = seen.iter().find(|s| s.method == "POST").unwrap();
    let path = post.body["path"].as_str().unwrap();
    assert!(
        path.starts_with("/media/downloads/burrata/burrata-handoff-")
            && path.ends_with("/Art - Alb")
    );
    // Copy mode always retains originals.
    assert!(library.join("01.flac").exists());
    let scan = stage.join(path.strip_prefix("/media/downloads/burrata/").unwrap());
    assert_stage_cleanup(&scan, &outcome);
}

#[tokio::test]
async fn saving_warns_when_lidarr_cannot_see_a_mapped_or_staging_folder() {
    let env = env();
    let (lurl, _seen) = serve(lidarr_with_folders(&["/media/downloads"])).await;
    let share = env.dir.join("share");
    std::fs::create_dir_all(share.join("staging")).unwrap();
    let saved = save(
        &env.store,
        &env.connections,
        &json!({"settings": {
            "lidarr": {"enabled": true, "url": lurl,
                "stagingFolder": share.join("staging"),
                "pathMap": [
                    {"local": &share, "remote": "/media/downloads"},
                    {"local": env.dir.join("nowhere"), "remote": "/media/missing"}]}},
            "lidarrApiKey": LIDARR_KEY}),
    )
    .await
    .unwrap();
    let warnings: Vec<String> = saved["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_owned())
        .collect();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("nowhere") && w.contains("does not exist")),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("/media/missing") && w.contains("not found by Lidarr")),
        "{warnings:?}"
    );
    // /media/downloads is visible, but the staging folder maps below it and
    // is not listed.
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("Staging folder as Lidarr sees it")),
        "{warnings:?}"
    );
    assert!(
        !warnings.iter().any(|w| w.contains("/media/downloads was")),
        "{warnings:?}"
    );
    assert_no_secrets(&env, &saved.to_string());
}

// ---------------------------------------------------- data-loss regressions

fn asset_at(id: &str, path: &std::path::Path) -> burrata_core::models::LocalAsset {
    let track = burrata_core::models::Track {
        id: format!("fixture:{id}"),
        provider: "fixture".into(),
        provider_id: id.into(),
        artist: "Art".into(),
        title: id.into(),
        provenance: json!({"publicationJobId": "job-x"}),
        ..Default::default()
    };
    burrata_core::models::LocalAsset {
        id: id.into(),
        recording_id: track.id.clone(),
        path: path.to_string_lossy().into_owned(),
        hash: burrata_core::file_identity::hash_file(path).unwrap(),
        source_codec: "flac".into(),
        final_codec: "flac".into(),
        source_bitrate: None,
        final_bitrate: None,
        sample_rate: None,
        channels: None,
        bit_depth: None,
        duration_seconds: None,
        size_bytes: None,
        bitrate_origin: None,
        processing: "managed".into(),
        track,
    }
}

/// Lidarr that reports `held` as the album's files.
fn lidarr_holding(held: Vec<PathBuf>) -> Responder {
    let base = lidarr(vec![("completed", None)]);
    Arc::new(move |seen, index| {
        if seen.path == "/api/v1/rootfolder" {
            return (
                200,
                json!([{"path":held.first().and_then(|p|p.parent()),"accessible":true}]),
            );
        }
        if seen.path == "/api/v1/trackfile" {
            let files: Vec<Value> = held
                .iter()
                .map(|p| json!({"path": p.to_string_lossy()}))
                .collect();
            return (200, Value::Array(files));
        }
        base(seen, index)
    })
}

fn register(env: &Env, job: &str, id: &str, path: &std::path::Path) {
    let mut asset = asset_at(id, path);
    asset.track.provenance["publicationJobId"] = json!(job);
    env.store.save_asset(&asset).unwrap();
    let job:burrata_core::models::DownloadJob=serde_json::from_value(json!({
        "id":job,"track":asset.track,"candidate":burrata_core::models::Candidate::default(),
        "state":"completed","progress":100.0,"outputPath":path,"createdAt":"2026-12-11","outputProfile":"source"
    })).unwrap();
    env.store.save_job(&job).unwrap();
}

struct MoveSetup {
    env: Env,
    originals: Vec<PathBuf>,
    held_dir: PathBuf,
    lurl: String,
}

async fn lidarr_move_setup(held_names: &[&str]) -> MoveSetup {
    let setup = unregistered_move_setup(held_names).await;
    register_album(&setup);
    setup
}
fn register_album(setup: &MoveSetup) {
    register(&setup.env, "job-1", "one", &setup.originals[0]);
    register(&setup.env, "job-x", "two", &setup.originals[1]);
}
async fn unregistered_move_setup(held_names: &[&str]) -> MoveSetup {
    let env = env();
    let library = env.dir.join("library/Art/Alb");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(library.join("01.flac"), b"track-one").unwrap();
    std::fs::write(library.join("02.flac"), b"track-two").unwrap();
    let held_dir = env.dir.join("lidarr-library");
    std::fs::create_dir_all(&held_dir).unwrap();
    for name in held_names {
        let content: &[u8] = if *name == "01.flac" {
            b"track-one"
        } else {
            b"track-two"
        };
        std::fs::write(held_dir.join(name), content).unwrap();
    }
    let held = held_names.iter().map(|n| held_dir.join(n)).collect();
    let (lurl, _) = serve(lidarr_holding(held)).await;
    env.configure(Some(&lurl), None, "", "move").await;
    MoveSetup {
        originals: vec![library.join("01.flac"), library.join("02.flac")],
        env,
        held_dir,
        lurl,
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_completed_lidarr_scan_that_imported_one_file_keeps_the_other_original() {
    let setup = lidarr_move_setup(&["01.flac"]).await;
    let mut event = album_event(&setup.env.dir);
    event.paths = setup.originals.clone();
    let outcome = setup.env.connector().on_download_finished(event).await;
    assert_eq!(outcome.status, ImportStatus::Failed, "{outcome:?}");
    assert!(
        !setup.originals[0].exists(),
        "confirmed original is removed"
    );
    assert!(setup.originals[1].exists(), "unimported original is kept");
    assert!(
        outcome.message.as_deref().unwrap_or("").contains("1 of 2"),
        "{outcome:?}"
    );
    assert!(outcome.library_paths.contains(&setup.originals[1]));
    assert!(setup.held_dir.join("01.flac").exists());
}

#[tokio::test]
async fn an_empty_lidarr_import_deletes_nothing() {
    let setup = lidarr_move_setup(&[]).await;
    let mut event = album_event(&setup.env.dir);
    event.paths = setup.originals.clone();
    let outcome = setup.env.connector().on_download_finished(event).await;
    assert!(setup.originals.iter().all(|p| p.exists()), "{outcome:?}");
    assert!(outcome.message.is_some());
    let _ = &setup.lurl;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_confirmed_lidarr_import_moves_the_library_asset_before_the_original_goes() {
    let setup = lidarr_move_setup(&["01.flac", "02.flac"]).await;

    let mut event = album_event(&setup.env.dir);
    event.paths = setup.originals.clone();
    setup.env.connector().on_download_finished(event).await;
    assert!(!setup.originals[0].exists());
    let now = setup.env.store.get_asset_by_id("one").unwrap().unwrap();
    assert_eq!(now.path, setup.held_dir.join("01.flac").to_string_lossy());
    assert!(std::path::Path::new(&now.path).is_file());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn loose_tracks_with_the_same_name_never_overwrite_each_other() {
    let env = env();
    let extras = env.dir.join("extras");
    env.configure(None, None, extras.to_str().unwrap(), "move")
        .await;
    std::fs::create_dir_all(&extras).unwrap();
    std::fs::write(extras.join("01 Intro.flac"), b"first album").unwrap();
    let source = env.dir.join("src/01 Intro.flac");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"second album").unwrap();
    let event = PostDownloadEvent {
        manual_import: false,
        job_ids: vec![],
        job_id: "job-3".into(),
        paths: vec![source.clone()],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    let outcome = env.connector().on_download_finished(event).await;
    assert_eq!(outcome.status, ImportStatus::Failed, "{outcome:?}");
    assert_eq!(
        std::fs::read(extras.join("01 Intro.flac")).unwrap(),
        b"first album"
    );
    let placed = &outcome.library_paths[0];
    assert_eq!(placed, &extras.join("01 Intro (2).flac"));
    assert_eq!(std::fs::read(placed).unwrap(), b"second album");
    assert!(source.exists(), "Unregistered file retained");

    // The same bytes again are recognised, not duplicated.
    std::fs::write(&source, b"second album").unwrap();
    let again = PostDownloadEvent {
        manual_import: false,
        job_ids: vec![],
        job_id: "job-4".into(),
        paths: vec![source.clone()],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    let outcome = env.connector().on_download_finished(again).await;
    assert_eq!(outcome.library_paths[0], extras.join("01 Intro (2).flac"));
    assert!(!extras.join("01 Intro (3).flac").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn moving_a_loose_track_moves_its_library_asset_too() {
    let env = env();
    let extras = env.dir.join("extras");
    env.configure(None, None, extras.to_str().unwrap(), "move")
        .await;
    let source = env.dir.join("src/song.flac");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"audio").unwrap();
    register(&env, "job-5", "song", &source);
    let event = PostDownloadEvent {
        manual_import: false,
        job_ids: vec![],
        job_id: "job-5".into(),
        paths: vec![source.clone()],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    let outcome = env.connector().on_download_finished(event).await;
    assert_eq!(outcome.status, ImportStatus::Available, "{outcome:?}");
    let target = extras.join("song.flac");
    assert!(!source.exists());
    let asset = env.store.get_asset_by_id("song").unwrap().unwrap();
    assert_eq!(asset.path, target.to_string_lossy());
    assert!(target.is_file());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn scan_never_receives_the_original_directory_even_when_lidarr_removes_a_file_then_fails() {
    let env = env();
    let event = album_event(&env.dir);
    let sentinel = event.paths[0].with_file_name("unrelated.flac");
    std::fs::write(&sentinel, b"unrelated").unwrap();
    let base = lidarr(vec![("failed", None)]);
    let (url, seen) = serve(Arc::new(move |s, n| {
        if s.method == "POST" {
            let path = PathBuf::from(s.body["path"].as_str().unwrap());
            std::fs::remove_file(path.join("01.flac")).unwrap();
            assert!(!path.join("unrelated.flac").exists());
        }
        base(s, n)
    }))
    .await;
    env.configure(Some(&url), None, "", "move").await;
    let mut settings = load_settings(&env.store).unwrap();
    settings.lidarr.staging_folder.clear();
    save_settings(&env.store, &settings).unwrap();
    let out = env.connector().on_download_finished(event.clone()).await;
    assert_eq!(out.status, ImportStatus::Failed);
    assert_eq!(command_post(&seen).body["importMode"], "Copy");
    assert!(event.paths.iter().all(|p| p.is_file()));
    assert_eq!(std::fs::read(sentinel).unwrap(), b"unrelated");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn overlapping_and_restarted_hooks_resume_one_command_and_leave_foreign_files() {
    let env = env();
    let event = album_event(&env.dir);
    let old = env.dir.join("stage/burrata-job-1/Alb");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("sentinel"), b"retained").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(old.join("sentinel"), old.join("01.flac")).unwrap();
    let base = lidarr(vec![("completed", None)]);
    let (url, seen) = serve(Arc::new(move |s, n| {
        if s.path == "/api/v1/command/7" && n < 2 {
            return (503, json!({}));
        }
        base(s, n)
    }))
    .await;
    env.configure(Some(&url), None, "", "move").await;
    register(&env, "job-1", "one", &event.paths[0]);
    register(&env, "job-x", "two", &event.paths[1]);
    let connector = env.connector();
    let (a, b) = tokio::join!(
        connector.on_download_finished(event.clone()),
        connector.on_download_finished(event.clone())
    );
    assert_eq!(a.status, ImportStatus::Failed);
    assert_eq!(b.status, ImportStatus::Failed);
    let scan = PathBuf::from(command_post(&seen).body["path"].as_str().unwrap());
    assert!(scan.join("01.flac").is_file());
    let queue = env.store.download_import("job-1").unwrap().unwrap();
    let manifest: Value = serde_json::from_str(
        &env.store
            .download_handoff(queue["attempt"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["command"], 7);
    std::fs::write(scan.join("foreign"), b"unowned").unwrap();
    env.connector().on_download_finished(event).await;
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|s| s.method == "POST")
            .count(),
        1
    );
    assert_eq!(std::fs::read(scan.join("foreign")).unwrap(), b"unowned");
    assert_eq!(std::fs::read(old.join("sentinel")).unwrap(), b"retained");
    assert!(!env.store.pending_download_imports().unwrap().is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn second_album_pass_excludes_the_already_imported_job() {
    let setup = lidarr_move_setup(&["01.flac", "02.flac"]).await;
    let mut event = album_event(&setup.env.dir);
    event.paths = vec![setup.originals[0].clone()];
    setup
        .env
        .connector()
        .on_download_finished(event.clone())
        .await;
    let imported = setup.held_dir.join("01.flac");
    assert!(!setup.originals[0].exists());
    event.paths = vec![imported.clone(), setup.originals[1].clone()];
    setup.env.connector().on_download_finished(event).await;
    assert_eq!(std::fs::read(imported).unwrap(), b"track-one");
    assert!(!setup.originals[1].exists());
}

#[tokio::test]
async fn copy_never_redirects_registered_jobs_and_a_bad_mount_cannot_authorize_move() {
    for mode in ["copy", "move"] {
        let setup = unregistered_move_setup(&["01.flac", "02.flac"]).await;
        let mut settings = load_settings(&setup.env.store).unwrap();
        if mode == "move" {
            settings.lidarr.path_map = vec![PathMapping {
                local: setup.originals[0]
                    .parent()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                remote: setup.held_dir.to_string_lossy().into_owned(),
            }];
        } else {
            settings.lidarr.import_mode = ImportMode::Copy
        }
        save_settings(&setup.env.store, &settings).unwrap();
        register_album(&setup);
        let mut event = album_event(&setup.env.dir);
        event.paths = setup.originals.clone();
        let out = setup.env.connector().on_download_finished(event).await;
        assert_eq!(
            out.status,
            if mode == "copy" && cfg!(unix) {
                ImportStatus::Available
            } else {
                ImportStatus::Failed
            },
            "{out:?}"
        );
        if mode == "copy" && !cfg!(unix) {
            assert!(out
                .message
                .as_deref()
                .is_some_and(|message| message.contains("Unverified handoff files retained")));
            for name in ["01.flac", "02.flac"] {
                assert!(out.library_paths.contains(&setup.held_dir.join(name)));
            }
        }
        assert_eq!(
            setup
                .env
                .store
                .get_asset_by_id("one")
                .unwrap()
                .unwrap()
                .path,
            setup.originals[0].to_string_lossy()
        );
        assert_eq!(
            setup
                .env
                .store
                .get_job("job-1")
                .unwrap()
                .output_path
                .unwrap(),
            setup.originals[0].to_string_lossy()
        );
        assert!(setup.originals.iter().all(|p| p.is_file()));
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn same_length_edit_during_scan_and_rejected_job_commit_retain_both_sources() {
    let setup = unregistered_move_setup(&["01.flac", "02.flac"]).await;
    let source = setup.originals[0].clone();
    let base = lidarr_holding(vec![
        setup.held_dir.join("01.flac"),
        setup.held_dir.join("02.flac"),
    ]);
    let (url, _) = serve(Arc::new(move |s, i| {
        if s.path == "/api/v1/command/7" {
            std::fs::write(&source, b"track-NEW").unwrap()
        }
        base(s, i)
    }))
    .await;
    setup.env.configure(Some(&url), None, "", "move").await;
    register_album(&setup);
    let mut job = setup.env.store.get_job("job-x").unwrap();
    job.state = "failed".into();
    setup.env.store.save_job(&job).unwrap();
    let mut event = album_event(&setup.env.dir);
    event.paths = setup.originals.clone();
    assert_eq!(
        setup
            .env
            .connector()
            .on_download_finished(event)
            .await
            .status,
        ImportStatus::Failed
    );
    assert_eq!(std::fs::read(&setup.originals[0]).unwrap(), b"track-NEW");
    assert_eq!(std::fs::read(&setup.originals[1]).unwrap(), b"track-two");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn extras_already_in_place_and_numbered_collision_are_safe() {
    let env = env();
    let extras = env.dir.join("extras");
    std::fs::create_dir_all(&extras).unwrap();
    env.configure(None, None, extras.to_str().unwrap(), "move")
        .await;
    for (name, bytes) in [("x.flac", "one"), ("x (2).flac", "two")] {
        let path = extras.join(name);
        std::fs::write(&path, bytes).unwrap();
        register(&env, name, name, &path);
        let event = PostDownloadEvent {
            manual_import: false,
            job_id: name.into(),
            job_ids: vec![],
            paths: vec![path.clone()],
            kind: DownloadKind::Track,
            album: AlbumMeta::default(),
        };
        env.connector().on_download_finished(event).await;
        assert_eq!(std::fs::read_to_string(path).unwrap(), bytes);
    }
    let source = env.dir.join("x.flac");
    std::fs::write(&source, b"three").unwrap();
    register(&env, "third", "third", &source);
    env.connector()
        .on_download_finished(PostDownloadEvent {
            manual_import: false,
            job_id: "third".into(),
            job_ids: vec![],
            paths: vec![source],
            kind: DownloadKind::Track,
            album: AlbumMeta::default(),
        })
        .await;
    assert_eq!(std::fs::read(extras.join("x (3).flac")).unwrap(), b"three");
    assert_eq!(std::fs::read(extras.join("x (2).flac")).unwrap(), b"two");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn partial_mapped_move_preserves_both_messages_and_never_sends_host_paths() {
    let setup = unregistered_move_setup(&["01.flac"]).await;
    let (lidarr, _) = serve(lidarr_holding(vec![
        PathBuf::from("/container/album/01.flac"),
        PathBuf::from("/container/album/other.flac"),
    ]))
    .await;
    let (jelly, seen) = serve(Arc::new(|_, _| (500, json!({})))).await;
    setup
        .env
        .configure(Some(&lidarr), Some(&jelly), "", "move")
        .await;
    let mut settings = load_settings(&setup.env.store).unwrap();
    settings.lidarr.path_map = vec![PathMapping {
        local: setup.held_dir.to_string_lossy().into_owned(),
        remote: "/container/album".into(),
    }];
    save_settings(&setup.env.store, &settings).unwrap();
    register_album(&setup);
    let mut event = album_event(&setup.env.dir);
    event.paths = setup.originals.clone();
    let out = setup.env.connector().on_download_finished(event).await;
    let message = out.message.unwrap();
    assert!(
        message.contains("1 of 2") && message.contains("Jellyfin"),
        "{message}"
    );
    assert_eq!(out.jellyfin, "failed");
    assert_eq!(out.library_paths.len(), 2);
    assert!(out.library_paths.contains(&setup.held_dir.join("01.flac")));
    assert!(out.library_paths.contains(&setup.originals[1]));
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/Library/Refresh");
    assert!(calls[0].body.is_null());
}

#[tokio::test]
async fn corrupted_asset_payload_does_not_authorize_unlink() {
    let setup = lidarr_move_setup(&["01.flac"]).await;
    setup
        .env
        .store
        .lock_connection()
        .unwrap()
        .execute("UPDATE local_assets SET payload='{}' WHERE id='one'", [])
        .unwrap();
    let mut event = album_event(&setup.env.dir);
    event.paths = setup.originals.clone();
    let out = setup.env.connector().on_download_finished(event).await;
    assert_eq!(out.status, ImportStatus::Failed);
    assert!(setup.originals.iter().all(|p| p.is_file()));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn restart_after_database_commit_never_unlinks_a_reused_source_name() {
    let env = env();
    let extras = env.dir.join("extras");
    env.configure(None, None, extras.to_str().unwrap(), "move")
        .await;
    let source = env.dir.join("song.flac");
    std::fs::write(&source, b"audio").unwrap();
    register(&env, "job", "asset", &source);
    let event = PostDownloadEvent {
        manual_import: false,
        job_id: "job".into(),
        job_ids: vec![],
        paths: vec![source.clone()],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    env.connector().on_download_finished(event.clone()).await;
    // Reopen the journal as if the process stopped after the move commit,
    // before it could checkpoint cleanup. A new download occupies the name.
    std::fs::write(&source, b"other").unwrap();
    env.store
        .lock_connection()
        .unwrap()
        .execute("UPDATE download_imports SET done=0 WHERE job_id='job'", [])
        .unwrap();
    let out = env.connector().on_download_finished(event).await;
    assert_eq!(out.status, ImportStatus::Failed);
    assert_eq!(std::fs::read(&source).unwrap(), b"other");
    assert_eq!(std::fs::read(extras.join("song.flac")).unwrap(), b"audio");
    assert_eq!(
        env.store.get_job("job").unwrap().output_path.unwrap(),
        extras.join("song.flac").to_string_lossy()
    );
    assert!(!env.store.pending_download_imports().unwrap().is_empty());
}

#[test]
fn repeated_remote_roots_are_ambiguous_and_default_handoff_is_copy() {
    let mut settings = ConnectorSettings::default();
    assert_eq!(settings.lidarr.import_mode, ImportMode::Copy);
    settings.lidarr.path_map = vec![
        PathMapping {
            local: "/first".into(),
            remote: "/music/".into(),
        },
        PathMapping {
            local: "/second".into(),
            remote: "/music".into(),
        },
    ];
    assert!(validate_settings(&settings).is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn publication_precedes_first_hook_and_rejects_changed_policy_or_same_byte_replacement() {
    for change_policy in [true, false] {
        let env = env();
        let extras = env.dir.join("extras");
        let source = env.dir.join("song.flac");
        env.configure(
            None,
            None,
            extras.to_str().unwrap(),
            if change_policy { "copy" } else { "move" },
        )
        .await;
        std::fs::write(&source, b"audio").unwrap();
        register(&env, "job", "song", &source);
        if change_policy {
            env.configure(None, None, extras.to_str().unwrap(), "move")
                .await;
        } else {
            std::fs::rename(&source, env.dir.join("previous")).unwrap();
            std::fs::write(&source, b"audio").unwrap();
        }
        let event = PostDownloadEvent {
            manual_import: false,
            job_ids: vec![],
            job_id: "job".into(),
            paths: vec![source.clone()],
            kind: DownloadKind::Track,
            album: AlbumMeta::default(),
        };
        assert_eq!(
            env.connector().on_download_finished(event).await.status,
            ImportStatus::Failed
        );
        assert_eq!(std::fs::read(source).unwrap(), b"audio");
        assert!(!extras.join("song.flac").exists());
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stale_keep_and_analysis_cannot_revert_a_move() {
    let mut setup = lidarr_move_setup(&["01.flac", "02.flac"]).await;
    let store = &setup.env.store;
    let old = store.get_asset_by_id("one").unwrap().unwrap();
    let mut snapshot = old.track.clone();
    snapshot.local_path = Some(old.path.clone());
    let bookmark = store
        .create_track_bookmark("one", None, &snapshot, 0.0, None)
        .unwrap();
    let mut keep = store.get_job("job-1").unwrap();
    keep.id = "second-keep".into();
    keep.state = "validating".into();
    keep.output_path = None;
    store.save_job(&keep).unwrap();
    let mut event = album_event(&setup.env.dir);
    event.paths = setup.originals.clone();
    setup.env.connector().on_download_finished(event).await;
    assert!(store.save_asset(&old).is_err());
    assert!(store
        .save_analyzed_asset(&old, &old.hash, "analysis", &json!({}))
        .is_err());
    let asset = store.get_asset_by_id("one").unwrap().unwrap();
    assert_eq!(asset.path, setup.held_dir.join("01.flac").to_string_lossy());
    assert_eq!(
        store.get_job("job-1").unwrap().output_path,
        Some(asset.path.clone())
    );
    keep.state = "completed".into();
    keep.output_path = Some(old.path.clone());
    assert!(store.complete_download(&keep, &old).is_err());
    keep.output_path = Some(asset.path.clone());
    store.complete_download(&keep, &asset).unwrap();
    for _ in 0..2 {
        setup.env.reopen();
        let store = &setup.env.store;
        assert_eq!(
            store
                .get_track_bookmark(&bookmark.id)
                .unwrap()
                .unwrap()
                .track
                .local_path
                .as_ref(),
            Some(&asset.path)
        );
        for id in ["job-1", "second-keep"] {
            assert_eq!(
                store.get_job(id).unwrap().output_path.as_ref(),
                Some(&asset.path)
            );
        }
        assert_eq!(
            std::fs::read(&store.get_asset_by_id("one").unwrap().unwrap().path).unwrap(),
            b"track-one"
        );
    }
}

#[tokio::test]
async fn repeated_missing_second_file_never_stages_an_album_prefix() {
    let mut env = env();
    let event = album_event(&env.dir);
    let (url, seen) = serve(lidarr(vec![("completed", None)])).await;
    env.configure(Some(&url), None, "", "copy").await;
    register(&env, "job-1", "one", &event.paths[0]);
    register(&env, "job-x", "two", &event.paths[1]);
    std::fs::remove_file(&event.paths[1]).unwrap();
    for _ in 0..3 {
        env.reopen();
        assert_eq!(
            env.connector()
                .on_download_finished(event.clone())
                .await
                .status,
            ImportStatus::Failed
        );
        assert_eq!(env.store.pending_download_imports().unwrap().len(), 2);
        assert!(std::fs::read_dir(env.dir.join("stage"))
            .unwrap()
            .flatten()
            .all(|e| !e
                .file_name()
                .to_string_lossy()
                .starts_with("burrata-handoff-")));
    }
    assert!(seen.lock().unwrap().iter().all(|s| s.method != "POST"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn second_file_checkpoint_failure_resumes_one_album_after_three_reopens() {
    let mut env = env();
    let event = album_event(&env.dir);
    let (url, seen) = serve(lidarr(vec![("completed", None)])).await;
    env.configure(Some(&url), None, "", "copy").await;
    register(&env, "job-1", "one", &event.paths[0]);
    register(&env, "job-x", "two", &event.paths[1]);
    let mut prefix = None;
    for _ in 0..3 {
        env.reopen();
        env.store
            .lock_connection()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER disk_full BEFORE UPDATE ON download_handoffs
             WHEN json_extract(NEW.manifest,'$.files[1].stage_cleanup') IS NOT NULL
             BEGIN SELECT RAISE(ABORT,'disk full'); END;",
            )
            .unwrap();
        assert_eq!(
            env.connector()
                .on_download_finished(event.clone())
                .await
                .status,
            ImportStatus::Failed
        );
        let row = env.store.download_import("job-1").unwrap().unwrap();
        let manifest: Value = serde_json::from_str(
            &env.store
                .download_handoff(row["attempt"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        let scan = PathBuf::from(manifest["scan"].as_str().unwrap());
        let path = scan.join("01.flac");
        let seal = burrata_core::safe_copy::seal(&path).unwrap();
        assert_eq!(prefix.get_or_insert(seal.clone()), &seal);
        assert!(!scan.join("02.flac").exists());
        assert_eq!(std::fs::read_dir(scan).unwrap().count(), 1);
        assert!(seen.lock().unwrap().iter().all(|s| s.method != "POST"));
        assert_eq!(env.store.pending_download_imports().unwrap().len(), 2);
    }
    env.reopen();
    env.connector().on_download_finished(event.clone()).await;
    env.reopen();
    env.connector().on_download_finished(event).await;
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|s| s.method == "POST")
            .count(),
        1
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_failed_handoff_is_retried_from_the_file_without_a_second_download() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let env = env();
    let fixed = Arc::new(AtomicBool::new(false));
    let base = lidarr(vec![("completed", None)]);
    let failing = lidarr(vec![("failed", Some("no match"))]);
    let flag = fixed.clone();
    let responder: Responder = Arc::new(move |seen, index| {
        let working = flag.load(Ordering::SeqCst);
        match (seen.method.as_str(), seen.path.as_str()) {
            ("GET", "/api/v1/album/lookup") => (
                200,
                json!([{"id": 0, "title": "Alb", "foreignAlbumId": "rg-1",
                    "artist": {"artistName": "Art"}}]),
            ),
            ("POST", "/api/v1/album") => (201, json!({"id": 9})),
            ("GET", "/api/v1/rootfolder") => (
                200,
                json!([{"path": "/music", "accessible": true, "defaultQualityProfileId": 1,
                    "defaultMetadataProfileId": 1}]),
            ),
            _ if working => base(seen, index),
            _ => failing(seen, index),
        }
    });
    let (lurl, lseen) = serve(responder).await;
    let (jurl, jseen) = serve(jellyfin(true)).await;
    env.configure(Some(&lurl), Some(&jurl), "", "copy").await;
    let mut event = album_event(&env.dir);
    event.paths.truncate(1);
    event.job_ids = vec!["job-1".into()];
    register(&env, "job-1", "one", &event.paths[0]);

    let connector = env.connector();
    let first = connector.on_download_finished(event.clone()).await;
    assert_eq!(first.status, ImportStatus::Failed, "{first:?}");
    let row = env.store.download_import("job-1").unwrap().unwrap();
    assert!(row["attempt"].is_string() && row["done"] == false);

    // A preview changes nothing; an unknown download is refused.
    let jobs = vec!["job-1".to_string()];
    let preview = connector.plan_retry(&jobs, false).unwrap();
    assert_eq!(
        (preview.rerun.clone(), preview.running.len()),
        (jobs.clone(), 0)
    );
    assert!(env.store.download_import("job-1").unwrap().unwrap()["attempt"].is_string());
    assert!(connector.plan_retry(&["nope".to_string()], false).is_err());

    // Applying forgets the failed attempt; the next handoff scans again from the same file.
    connector.plan_retry(&jobs, true).unwrap();
    assert!(env.store.download_import("job-1").unwrap().unwrap()["attempt"].is_null());
    fixed.store(true, Ordering::SeqCst);
    let second = connector.on_download_finished(event.clone()).await;
    let scans = |seen: &Arc<Mutex<Vec<Seen>>>| {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|s| s.method == "POST" && s.path == "/api/v1/command")
            .count()
    };
    assert_eq!(scans(&lseen), 2, "{second:?}");
    assert!(
        !jseen.lock().unwrap().is_empty(),
        "Jellyfin refreshed after the retried handoff"
    );
    assert!(event.paths[0].is_file(), "the file is still the one copy");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn direct_library_bypasses_lidarr_and_checks_the_exact_indexed_path() {
    use burrata_core::models::{DownloadLayout, Settings};
    use burrata_providers::media::{journaled_publish_with_layout, recover_download_publications};

    let mut env = env();
    let root = env.dir.join("music");
    let source = root.join(".burrata-staging/job-x/original.flac");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"original audio with tagged metadata").unwrap();
    let expected = root.join("Art/Alb/10 - track.flac");
    let mapped = "/music/Art/Alb/10 - track.flac";
    let (lidarr_url, lidarr_calls) = serve(lidarr(vec![("completed", None)])).await;
    let (jellyfin_url, jellyfin_calls) = serve(Arc::new(move |request, index| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/Library/Media/Updated") => (204, Value::Null),
            ("GET", "/Items") if index == 0 => {
                (200, json!({"Items": [{"Path": "/another/track.flac"}]}))
            }
            ("GET", "/Items") => (200, json!({"Items": [{"Path": mapped}]})),
            _ => (404, Value::Null),
        }
    }))
    .await;
    env.configure(Some(&lidarr_url), Some(&jellyfin_url), "", "move")
        .await;
    let mut settings = load_settings(&env.store).unwrap();
    settings.direct_library_folder = root.to_str().unwrap().into();
    settings.jellyfin_library_folder = "/music".into();
    save_settings(&env.store, &settings).unwrap();
    let mut asset = asset_at("track", &source);
    asset.track.artist = "Art".into();
    asset.track.album = Some("Alb".into());
    asset.track.track_number = Some(10);
    asset.track.provenance["directLibraryPublication"] = json!(true);
    let job: burrata_core::models::DownloadJob = serde_json::from_value(json!({
        "id": "job-x", "track": asset.track, "candidate": burrata_core::models::Candidate::default(),
        "state": "interrupted", "progress": 98.0, "createdAt": "2026-12-11", "outputProfile": "source"
    })).unwrap();
    env.store.save_job(&job).unwrap();
    env.store.pin_download_policy(&job.id).unwrap();
    let download_settings = Settings {
        music_directory: root.to_string_lossy().into_owned(),
        ..Settings::default()
    };
    journaled_publish_with_layout(
        &source,
        &download_settings,
        &job.id,
        "track",
        "flac",
        &mut asset,
        None,
        DownloadLayout::LidarrJellyfin,
        None,
    )
    .unwrap();
    // Simulate a restart after durable publication and before the database update.
    env.reopen();
    recover_download_publications(&env.store, &download_settings).unwrap();
    let recovered = env.store.get_job(&job.id).unwrap();
    assert_eq!(recovered.state, "completed");
    assert_eq!(recovered.output_path.as_deref(), expected.to_str());
    let event = PostDownloadEvent {
        manual_import: false,
        job_ids: vec![job.id.clone()],
        job_id: job.id,
        paths: vec![expected.clone()],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    let connector = env.connector();
    let outcome = connector.on_download_finished(event.clone()).await;
    assert_eq!(outcome.status, ImportStatus::Available, "{outcome:?}");
    assert_eq!(outcome.jellyfin, "verified");
    assert_eq!(outcome.library_paths, vec![expected.clone()]);
    assert_eq!(
        std::fs::read(&expected).unwrap(),
        b"original audio with tagged metadata"
    );
    assert!(lidarr_calls.lock().unwrap().is_empty());
    {
        let calls = jellyfin_calls.lock().unwrap();
        assert_eq!(calls[0].body["Updates"][0]["Path"], mapped);
        assert_eq!(calls.iter().filter(|call| call.path == "/Items").count(), 2);
    }

    // A distinct acquisition for the same target must neither overwrite it
    // nor create a duplicate with a suffixed filename.
    let second = root.join(".burrata-staging/job-second/second.opus");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    std::fs::write(&second, b"different audio").unwrap();
    let mut asset = asset_at("track", &second);
    asset.track.album = Some("Alb".into());
    asset.track.track_number = Some(10);
    asset.track.provenance["directLibraryPublication"] = json!(true);
    let err = journaled_publish_with_layout(
        &second,
        &download_settings,
        "job-second",
        "track",
        "opus",
        &mut asset,
        None,
        DownloadLayout::LidarrJellyfin,
        None,
    )
    .unwrap_err();
    assert!(err.contains("already has a filename"));
    assert_eq!(
        std::fs::read(&expected).unwrap(),
        b"original audio with tagged metadata"
    );
    assert!(!source.exists());
    assert_eq!(expected.parent().unwrap().read_dir().unwrap().count(), 1);
}

/// Publish only synthetic audio under the connector test's private temp root,
/// leaving a durable journal for the restart-recovery path to consume.
fn publish_direct_fixtures(
    env: &Env,
    root: &std::path::Path,
    tracks: &[(&str, &str, &str, u32)],
) -> Vec<(String, PathBuf, String)> {
    use burrata_core::models::{DownloadLayout, Settings};
    use burrata_providers::media::journaled_publish_with_layout;

    let settings = Settings {
        music_directory: root.to_string_lossy().into_owned(),
        ..Settings::default()
    };
    tracks
        .iter()
        .map(|(job_id, artist, album, number)| {
            let source = root
                .join(".burrata-staging")
                .join(job_id)
                .join("source.flac");
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(&source, format!("fixture bytes for {job_id}")).unwrap();
            let mut asset = asset_at(job_id, &source);
            asset.track.provenance["publicationJobId"] = json!(job_id);
            asset.track.artist = (*artist).into();
            asset.track.album = Some((*album).into());
            asset.track.title = format!("Track {number}");
            asset.track.track_number = Some(*number);
            asset.track.provenance["directLibraryPublication"] = json!(true);
            let job: burrata_core::models::DownloadJob = serde_json::from_value(json!({
                "id": job_id,
                "track": asset.track,
                "candidate": burrata_core::models::Candidate::default(),
                "state": "interrupted",
                "progress": 98.0,
                "createdAt": "2026-12-11",
                "outputProfile": "source"
            }))
            .unwrap();
            env.store.save_job(&job).unwrap();
            env.store.pin_download_policy(job_id).unwrap();
            journaled_publish_with_layout(
                &source,
                &settings,
                job_id,
                "fixture",
                "flac",
                &mut asset,
                None,
                DownloadLayout::LidarrJellyfin,
                None,
            )
            .unwrap();
            (job_id.to_string(), PathBuf::from(asset.path), asset.hash)
        })
        .collect()
}

fn direct_jellyfin_fixture_root(env: &Env) -> PathBuf {
    if cfg!(windows) {
        env.dir.join("jellyfin-view")
    } else {
        PathBuf::from("/music")
    }
}

fn assert_unsealed_direct_publication_is_retained(
    env: &Env,
    outcome: &PostDownloadOutcome,
    published: &[(String, PathBuf, String)],
) {
    assert_eq!(outcome.status, ImportStatus::Failed, "{outcome:?}");
    assert!(outcome
        .message
        .as_deref()
        .is_some_and(|message| message.contains("Published file identity changed")));
    for (job, path, hash) in published {
        assert_eq!(burrata_core::file_identity::hash_file(path).unwrap(), *hash);
        assert_eq!(
            env.store.download_import(job).unwrap().unwrap()["done"],
            json!(false)
        );
    }
}

#[tokio::test]
async fn direct_album_and_mixed_events_retry_confirmation_without_republishing() {
    use burrata_core::models::Settings;
    use burrata_providers::media::recover_download_publications;

    let scenarios = [
        (
            DownloadKind::Album,
            vec![
                ("album-one", "Fixture Artist", "Fixture Album", 1),
                ("album-two", "Fixture Artist", "Fixture Album", 2),
            ],
        ),
        (
            DownloadKind::Track,
            vec![
                ("mixed-one", "Artist One", "Album One", 1),
                ("mixed-two", "Artist Two", "Album Two", 1),
                ("mixed-three", "Artist One", "Album Three", 4),
            ],
        ),
    ];

    for (kind, tracks) in scenarios {
        let mut env = env();
        let root = env.dir.join("music");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let jellyfin_root = direct_jellyfin_fixture_root(&env);
        let online = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (lidarr_url, lidarr_calls) = serve(lidarr(vec![("completed", None)])).await;
        let jelly_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let (jellyfin_url, jellyfin_calls) = serve({
            let online = online.clone();
            let jelly_paths = jelly_paths.clone();
            Arc::new(move |seen: &Seen, _: usize| match seen.path.as_str() {
                "/Library/Media/Updated" if online.load(std::sync::atomic::Ordering::SeqCst) => (204u16, Value::Null),
                "/Library/Media/Updated" | "/Library/Refresh"
                    if !online.load(std::sync::atomic::Ordering::SeqCst) => (503, json!({})),
                "/Library/Refresh" => (204, Value::Null),
                "/Items" if online.load(std::sync::atomic::Ordering::SeqCst) => (
                    200,
                    json!({"Items": jelly_paths.lock().unwrap().iter().map(|path| json!({"Path": path})).collect::<Vec<_>>() }),
                ),
                _ => (503, json!({})),
            }) as Responder
        })
        .await;
        env.configure(Some(&lidarr_url), Some(&jellyfin_url), "", "move")
            .await;
        let mut connector_settings = load_settings(&env.store).unwrap();
        connector_settings.direct_library_folder = root.to_string_lossy().into_owned();
        connector_settings.jellyfin_library_folder = jellyfin_root.to_string_lossy().into_owned();
        save_settings(&env.store, &connector_settings).unwrap();

        let published = publish_direct_fixtures(&env, &root, &tracks);
        *jelly_paths.lock().unwrap() = published
            .iter()
            .map(|(_, path, _)| {
                let relative = path.strip_prefix(&root).unwrap();
                jellyfin_root.join(relative).to_string_lossy().into_owned()
            })
            .collect();
        let download_settings = Settings {
            music_directory: root.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        env.reopen();
        recover_download_publications(&env.store, &download_settings).unwrap();

        let first = &tracks[0];
        let event = PostDownloadEvent {
            manual_import: false,
            job_id: published[0].0.clone(),
            job_ids: published.iter().map(|(id, _, _)| id.clone()).collect(),
            paths: published.iter().map(|(_, path, _)| path.clone()).collect(),
            kind,
            album: if kind == DownloadKind::Album {
                AlbumMeta {
                    artist: Some(first.1.into()),
                    album: Some(first.2.into()),
                    musicbrainz_release_group_id: None,
                }
            } else {
                AlbumMeta::default()
            },
        };
        let connector = env.connector();
        let failed = connector.on_download_finished(event.clone()).await;
        if !cfg!(unix) {
            assert_unsealed_direct_publication_is_retained(&env, &failed, &published);
            assert!(jellyfin_calls.lock().unwrap().is_empty());
            assert!(lidarr_calls.lock().unwrap().is_empty());
            continue;
        }
        assert_eq!(failed.status, ImportStatus::Failed, "{failed:?}");
        assert_eq!(failed.jellyfin, "failed");
        for (job, path, hash) in &published {
            assert!(path.is_file());
            assert_eq!(burrata_core::file_identity::hash_file(path).unwrap(), *hash);
            assert_eq!(
                env.store.download_import(job).unwrap().unwrap()["done"],
                json!(false)
            );
            let expected_entries = if kind == DownloadKind::Album { 2 } else { 1 };
            assert_eq!(
                path.parent().unwrap().read_dir().unwrap().count(),
                expected_entries
            );
        }
        assert!(lidarr_calls.lock().unwrap().is_empty());

        online.store(true, std::sync::atomic::Ordering::SeqCst);
        let verified = connector.on_download_finished(event).await;
        assert_eq!(verified.status, ImportStatus::Available, "{verified:?}");
        assert_eq!(verified.jellyfin, "verified");
        for (job, path, hash) in &published {
            assert!(path.is_file());
            assert_eq!(burrata_core::file_identity::hash_file(path).unwrap(), *hash);
            let expected_entries = if kind == DownloadKind::Album { 2 } else { 1 };
            assert_eq!(
                path.parent().unwrap().read_dir().unwrap().count(),
                expected_entries
            );
            assert_eq!(
                env.store.download_import(job).unwrap().unwrap()["done"],
                json!(true)
            );
        }
        assert!(lidarr_calls.lock().unwrap().is_empty());
        assert_eq!(
            jellyfin_calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.path == "/Items")
                .count(),
            published.len()
        );
    }
}

#[tokio::test]
async fn direct_visibility_retry_after_restart_does_not_notify_or_republish_again() {
    use burrata_core::models::Settings;
    use burrata_providers::media::recover_download_publications;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut env = env();
    let root = env.dir.join("music");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let jellyfin_root = direct_jellyfin_fixture_root(&env);
    let indexed = Arc::new(AtomicBool::new(false));
    let poll_started = Arc::new(tokio::sync::Notify::new());
    let expected = Arc::new(Mutex::new(String::new()));
    let (url, calls) = serve({
        let indexed = indexed.clone();
        let poll_started = poll_started.clone();
        let expected = expected.clone();
        Arc::new(move |seen: &Seen, _: usize| match seen.path.as_str() {
            "/Library/Media/Updated" => (204u16, Value::Null),
            "/Items" if indexed.load(Ordering::SeqCst) => (
                200,
                json!({"Items": [{"Path": expected.lock().unwrap().clone()}]}),
            ),
            "/Items" => {
                poll_started.notify_one();
                (200, json!({"Items": []}))
            }
            _ => (500, json!({})),
        }) as Responder
    })
    .await;
    env.configure(None, Some(&url), "", "move").await;
    let mut settings = load_settings(&env.store).unwrap();
    settings.direct_library_folder = root.to_string_lossy().into_owned();
    settings.jellyfin_library_folder = jellyfin_root.to_string_lossy().into_owned();
    save_settings(&env.store, &settings).unwrap();
    let published = publish_direct_fixtures(
        &env,
        &root,
        &[("late-index", "Fixture Artist", "Fixture Album", 1)],
    );
    let (job, path, hash) = &published[0];
    *expected.lock().unwrap() = jellyfin_root
        .join(path.strip_prefix(&root).unwrap())
        .to_string_lossy()
        .into_owned();
    recover_download_publications(
        &env.store,
        &Settings {
            music_directory: root.to_string_lossy().into_owned(),
            ..Settings::default()
        },
    )
    .unwrap();
    let event = PostDownloadEvent {
        manual_import: false,
        job_id: job.clone(),
        job_ids: vec![job.clone()],
        paths: vec![path.clone()],
        kind: DownloadKind::Track,
        album: AlbumMeta::default(),
    };
    let connector = env.connector();
    if !cfg!(unix) {
        let failed = connector.on_download_finished(event).await;
        assert_unsealed_direct_publication_is_retained(&env, &failed, &published);
        assert!(calls.lock().unwrap().is_empty());
        return;
    }
    let (failed, pending_status) =
        tokio::join!(connector.on_download_finished(event.clone()), async {
            poll_started.notified().await;
            let row = env.store.download_import(job).unwrap().unwrap();
            let manifest: Value = serde_json::from_str(
                &env.store
                    .download_handoff(row["attempt"].as_str().unwrap())
                    .unwrap(),
            )
            .unwrap();
            manifest["result"]["status"].clone()
        });
    assert_eq!(
        pending_status, "importing",
        "waiting is visible, not an early failed receipt"
    );
    assert_eq!(failed.status, ImportStatus::Failed);
    assert!(failed.message.unwrap().contains("Timed out"));
    let first = env.store.download_import(job).unwrap().unwrap();
    assert_eq!(first["done"], false);
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.path == "/Library/Media/Updated")
            .count(),
        1
    );
    drop(connector);
    env.reopen();
    let connector = env.connector();
    // Restart recovery keeps the original successful notification; an empty
    // index still times out with no repeated scan.
    let still_missing = connector.on_download_finished(event.clone()).await;
    assert_eq!(still_missing.status, ImportStatus::Failed);
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.path == "/Library/Media/Updated")
            .count(),
        1
    );
    let plan = connector.plan_retry(&[job.clone()], true).unwrap();
    assert_eq!(plan.rerun, [job.clone()]);
    let retry = PostDownloadEvent {
        manual_import: true,
        ..event
    };
    // An explicit retry of a genuinely missing item requests one fresh scan.
    let still_missing = connector.on_download_finished(retry.clone()).await;
    assert_eq!(still_missing.status, ImportStatus::Failed);
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.path == "/Library/Media/Updated")
            .count(),
        2
    );
    indexed.store(true, Ordering::SeqCst);
    // Once indexed, another explicit retry repairs the receipt without a scan.
    let verified = connector.on_download_finished(retry).await;
    assert_eq!(verified.status, ImportStatus::Available);
    assert_eq!(verified.jellyfin, "verified");
    let final_row = env.store.download_import(job).unwrap().unwrap();
    assert_eq!(final_row["done"], true);
    assert_eq!(first["attempt"], final_row["attempt"]);
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.path == "/Library/Media/Updated")
            .count(),
        2
    );
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.path == "/Library/Refresh")
            .count(),
        0
    );
    assert_eq!(burrata_core::file_identity::hash_file(path).unwrap(), *hash);
    assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 1);
}
