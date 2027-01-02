//! Item 69 slice 2 / 69b: downloads run on the headless daemon. A fake slskd
//! serves searches and "downloads" generated audio into a temp folder; the
//! credential store is in memory. Nothing touches real services, the real
//! keyring or any user data.
use burrata_core::models::{DownloadLayout, Track};
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use burrata_providers::connections::{ConnectionSettings, ConnectionUpdate, CredentialStore};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU8, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

// ---------------------------------------------------------------- fakes

#[derive(Default)]
struct MemoryKeyring(Mutex<HashMap<String, String>>);
impl CredentialStore for MemoryKeyring {
    fn get(&self, provider: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(provider).cloned())
    }
    fn set(&self, provider: &str, secret: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .insert(provider.into(), secret.into());
        Ok(())
    }
    fn delete(&self, provider: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(provider);
        Ok(())
    }
}

const OK: u8 = 0;
const HOLD: u8 = 1;
const FAIL: u8 = 2;

struct SlskdState {
    downloads: PathBuf,
    /// remote filename -> bytes
    files: Vec<(String, Vec<u8>)>,
    mode: AtomicU8,
    enqueued: AtomicUsize,
    /// Batch status polls served (a live worker keeps this growing).
    polls: AtomicUsize,
    /// Batch status polls answered while the transfer was held.
    holds: AtomicUsize,
    /// Remote transfer removals requested (a user cancel, never a host stop).
    deletes: AtomicUsize,
    batches: Mutex<HashMap<String, String>>,
    created: Mutex<std::collections::HashSet<String>>,
}

/// A small valid 8 kHz mono WAV of `seconds` of a sine tone.
fn wav(seconds: u32, hz: f64) -> Vec<u8> {
    let rate = 8000u32;
    let samples = rate * seconds;
    let mut data = Vec::new();
    for n in 0..samples {
        let v =
            (f64::sin(2.0 * std::f64::consts::PI * hz * n as f64 / rate as f64) * 8000.0) as i16;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

fn remote_name(number: u32, title: &str) -> String {
    format!("Music\\Fixture Artist\\Fixture Album\\{number:02} - Fixture Artist - {title}.wav")
}

async fn fake_slskd(
    downloads: &Path,
    files: Vec<(String, Vec<u8>)>,
) -> (String, Arc<SlskdState>, tokio::task::JoinHandle<()>) {
    use axum::{
        extract::{Path as AxPath, State},
        routing::{delete, get, post, put},
        Json, Router,
    };
    let state = Arc::new(SlskdState {
        downloads: downloads.to_path_buf(),
        files,
        mode: AtomicU8::new(OK),
        enqueued: AtomicUsize::new(0),
        polls: AtomicUsize::new(0),
        holds: AtomicUsize::new(0),
        deletes: AtomicUsize::new(0),
        batches: Mutex::new(HashMap::new()),
        created: Default::default(),
    });
    fn responses(state: &SlskdState) -> Value {
        json!([{
            "username": "peer",
            "hasFreeUploadSlot": true,
            "queueLength": 0,
            "uploadSpeed": 1_000_000,
            "files": state.files.iter().map(|(name, bytes)| json!({
                "filename": name, "size": bytes.len(), "length": 2.0, "bitRate": 128
            })).collect::<Vec<_>>()
        }])
    }
    let app = Router::new()
        .route(
            "/api/v0/application/version",
            get(|| async { Json(json!("0.0.0")) }),
        )
        .route("/api/v0/searches", post(|| async { Json(json!({})) }))
        .route(
            "/api/v0/searches/{id}",
            get(|State(s): State<Arc<SlskdState>>, AxPath(id): AxPath<String>| async move {
                Json(json!({"id": id, "state": "Completed, Succeeded", "isComplete": true,
                    "responseCount": 1, "fileCount": s.files.len(), "responses": responses(&s)}))
            })
            .put(|| async { axum::http::StatusCode::NO_CONTENT })
            .delete(|| async { axum::http::StatusCode::NO_CONTENT }),
        )
        .route(
            "/api/v0/searches/{id}/responses",
            get(|State(s): State<Arc<SlskdState>>| async move { Json(responses(&s)) }),
        )
        .route(
            "/api/v0/transfers/downloads/batches",
            post(
                |State(s): State<Arc<SlskdState>>, Json(body): Json<Value>| async move {
                    let id = body["id"].as_str().unwrap().to_owned();
                    let filename = body["files"][0]["filename"].as_str().unwrap().to_owned();
                    s.enqueued.fetch_add(1, Ordering::SeqCst);
                    s.batches.lock().unwrap().insert(id.clone(), filename);
                    Json(json!({"batch": {"transfers": [{"id": id}]}}))
                },
            ),
        )
        .route(
            "/api/v0/transfers/downloads/batches/{id}",
            get(
                |State(s): State<Arc<SlskdState>>, AxPath(id): AxPath<String>| async move {
                    s.polls.fetch_add(1, Ordering::SeqCst);
                    let filename = s.batches.lock().unwrap().get(&id).cloned();
                    let Some(filename) = filename else {
                        return Err(axum::http::StatusCode::NOT_FOUND);
                    };
                    let tid = id.clone();
                    match s.mode.load(Ordering::SeqCst) {
                        HOLD => {
                            s.holds.fetch_add(1, Ordering::SeqCst);
                            Ok(Json(json!({"batch": {"transfers": [
                            {"id": tid, "state": "Queued, Remotely", "percentComplete": 0.0}]}})))
                        }
                        FAIL => Ok(Json(json!({"batch": {"transfers": [
                            {"id": tid, "state": "Completed, Errored", "exception": "peer went away"}]}}))),
                        _ => {
                            let bytes = s
                                .files
                                .iter()
                                .find(|(name, _)| *name == filename)
                                .map(|(_, bytes)| bytes.clone())
                                .unwrap();
                            let base = filename.rsplit('\\').next().unwrap();
                            let dir = s.downloads.join(&id);
                            std::fs::create_dir_all(&dir).unwrap();
                            if s.created.lock().unwrap().insert(id.clone()) {
                                let mut file=std::fs::File::create_new(dir.join(base)).unwrap();
                                std::io::Write::write_all(&mut file,&bytes).unwrap();
                                file.sync_all().unwrap();
                            }
                            Ok(Json(json!({"batch": {"transfers": [
                                {"id": tid, "username":"peer","filename":filename,"size":bytes.len(),"state": "Completed, Succeeded",
                                 "percentComplete": 100.0, "bytesTransferred": bytes.len()}]}})))
                        }
                    }
                },
            ),
        )
        .route(
            "/api/v0/transfers/downloads/{user}/{id}",
            delete(|State(s): State<Arc<SlskdState>>,AxPath((peer,id)):AxPath<(String,String)>| async move {
                assert_eq!(peer,"peer");
                assert!(s.batches.lock().unwrap().contains_key(&id));
                s.deletes.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/api/v0/transfers/downloads/{user}/{id}/position",
            get(|| async { Json(json!(1)) }),
        )
        .route(
            "/api/v0/shares",
            get(|| async {
                Json(json!({"local": [{"id": "1", "alias": "Music", "localPath": "/srv/secret/music",
                    "remotePath": "Music", "files": 3, "directories": 1, "isExcluded": false}]}))
            })
            .put(|| async { axum::http::StatusCode::NO_CONTENT }),
        )
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (base, state, task)
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
struct JellyfinCall {
    method: String,
    path: String,
    body: Value,
}

#[cfg(target_os = "linux")]
struct JellyfinState {
    exact_path: PathBuf,
    calls: Mutex<Vec<JellyfinCall>>,
    item_lookups: AtomicUsize,
}

/// A Jellyfin connector fixture: exact-path update accepted, the first Items
/// response names a different path, later ones the exact indexed library file.
#[cfg(target_os = "linux")]
async fn fake_jellyfin(
    exact_path: &Path,
) -> (String, Arc<JellyfinState>, tokio::task::JoinHandle<()>) {
    use axum::{
        extract::State,
        http::StatusCode,
        routing::{get, post},
        Json, Router,
    };
    let state = Arc::new(JellyfinState {
        exact_path: exact_path.to_path_buf(),
        calls: Mutex::new(Vec::new()),
        item_lookups: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route(
            "/Library/Media/Updated",
            post(
                |State(s): State<Arc<JellyfinState>>, Json(body): Json<Value>| async move {
                    s.calls.lock().unwrap().push(JellyfinCall {
                        method: "POST".into(),
                        path: "/Library/Media/Updated".into(),
                        body,
                    });
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .route(
            "/Library/Refresh",
            post(|State(s): State<Arc<JellyfinState>>| async move {
                s.calls.lock().unwrap().push(JellyfinCall {
                    method: "POST".into(),
                    path: "/Library/Refresh".into(),
                    body: Value::Null,
                });
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/Items",
            get(|State(s): State<Arc<JellyfinState>>| async move {
                let lookup = s.item_lookups.fetch_add(1, Ordering::SeqCst);
                s.calls.lock().unwrap().push(JellyfinCall {
                    method: "GET".into(),
                    path: "/Items".into(),
                    body: Value::Null,
                });
                let path = if lookup == 0 {
                    s.exact_path.with_file_name("01 - Track One.wrong.wav")
                } else {
                    s.exact_path.clone()
                };
                Json(json!({"Items": [{"Name": "Track One", "Path": path}]}))
            }),
        )
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (base, state, task)
}

// -------------------------------------------------------------- harness

struct Harness {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
    slskd: Arc<SlskdState>,
    server: tokio::task::JoinHandle<()>,
    keyring: Arc<MemoryKeyring>,
}

const TITLES: [&str; 3] = ["Track One", "Track Two", "Track Three"];

impl Harness {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let slskd_downloads = dir.path().join("slskd-downloads");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&slskd_downloads).unwrap();
        std::fs::create_dir_all(&music).unwrap();
        let files: Vec<(String, Vec<u8>)> = TITLES
            .iter()
            .enumerate()
            .map(|(i, title)| {
                (
                    remote_name(i as u32 + 1, title),
                    wav(2, 220.0 * (i as f64 + 1.0)),
                )
            })
            .collect();
        let (url, slskd, server) = fake_slskd(&slskd_downloads, files).await;

        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        let keyring = Arc::new(MemoryKeyring::default());
        config.credentials = Some(keyring.clone());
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
        let ctx = &daemon.service.ctx;
        let mut connections = ConnectionSettings {
            discogs_enabled: false,
            lastfm_enabled: false,
            acoustid_enabled: false,
            ..ConnectionSettings::default()
        };
        connections.slskd.enabled = true;
        connections.slskd.base_url = url;
        connections.slskd.downloads_path = slskd_downloads.to_string_lossy().into_owned();
        ctx.connections
            .update(ConnectionUpdate {
                settings: connections,
                slskd_api_key: Some("test-key".into()),
                discogs_token: None,
                lastfm_api_key: None,
                acoustid_api_key: None,
                setlistfm_api_key: None,
                lyrics_translation_api_key: None,
                session_only: false,
            })
            .unwrap();
        let mut settings = ctx.store.settings().unwrap();
        settings.music_directory = music.to_string_lossy().into_owned();
        settings.preferred_download_source = "slskd".into();
        settings.download_fallback_enabled = false;
        ctx.store.save_settings(&settings).unwrap();
        let base = format!("http://{}", daemon.addr);
        Self {
            dir,
            daemon,
            client: reqwest::Client::new(),
            base,
            slskd,
            server,
            keyring,
        }
    }

    /// Stop the daemon and start a new one on the same data directory (the
    /// fake slskd and the credentials stay).
    async fn restart(self) -> Self {
        let Harness {
            dir,
            daemon,
            client,
            slskd,
            server,
            keyring,
            ..
        } = self;
        daemon.shutdown().await;
        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.credentials = Some(keyring.clone());
        // The previous daemon's data-dir lock can outlive shutdown() by a few
        // milliseconds; retry briefly instead of racing it.
        let mut attempts = 0;
        let daemon = loop {
            match start(config.clone()).await {
                Ok(daemon) => break daemon,
                Err(error) if error.contains("already uses") && attempts < 50 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => panic!("restart failed: {error}"),
            }
        };
        let base = format!("http://{}", daemon.addr);
        Harness {
            dir,
            daemon,
            client,
            base,
            slskd,
            server,
            keyring,
        }
    }

    fn store(&self) -> &burrata_store::storage::Store {
        &self.daemon.service.ctx.store
    }

    fn private_paths(&self) -> Vec<String> {
        vec![
            self.dir.path().to_string_lossy().into_owned(),
            "slskd-downloads".into(),
            "localPath".into(),
            "outputPath".into(),
        ]
    }

    /// Fails when a result carries a host path.
    fn assert_no_paths(&self, value: &Value) {
        let text = value.to_string();
        for private in self.private_paths() {
            assert!(!text.contains(&private), "{private} leaked: {text}");
        }
    }

    async fn call_with(&self, token: &str, body: Value) -> Result<Value, String> {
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
            let result = body["structuredContent"]["result"].clone();
            self.assert_no_paths(&result);
            Ok(result)
        }
    }

    async fn full(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_with(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn read_only(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.read_only.clone();
        self.call_with(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn envelope(&self, body: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_with(&token, body).await
    }

    fn save_track(&self, number: u32, title: &str) -> Track {
        let track = Track {
            id: format!("local:fixture-{number}"),
            provider: "local".into(),
            provider_id: format!("fixture-{number}"),
            source_url: format!("https://example.test/fixture-{number}"),
            title: title.into(),
            artist: "Fixture Artist".into(),
            album: Some("Fixture Album".into()),
            track_number: Some(number),
            duration_seconds: Some(2.0),
            ..Default::default()
        };
        self.store().save_track(&track).unwrap();
        track
    }

    fn album(&self) -> Vec<Track> {
        TITLES
            .iter()
            .enumerate()
            .map(|(i, title)| self.save_track(i as u32 + 1, title))
            .collect()
    }

    async fn wait_operation(&self, id: &str, states: &[&str]) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let status = self
                .read_only("get_download_operation", json!({"operationId": id}))
                .await
                .unwrap();
            if states.contains(&status["state"].as_str().unwrap()) {
                return status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "operation never reached {states:?}: {status}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn wait_job(&self, id: &str, state: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let job = self.store().get_job(id).unwrap();
            if job.state == state {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "job stuck in {}: {:?}",
                job.state,
                job.error
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    fn music_files(&self) -> usize {
        fn count(dir: &Path) -> usize {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        // Staging and retag scratch files are dot-names.
                        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                        .map(|e| {
                            if e.path().is_dir() {
                                count(&e.path())
                            } else {
                                // Sidecars (artwork, journals) are not tracks.
                                usize::from(e.path().extension().is_some_and(|x| x == "wav"))
                            }
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        count(&self.dir.path().join("music"))
    }

    /// Names of the audio files in the library, relative to it.
    fn music_names(&self) -> Vec<String> {
        fn walk(dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                if entry.path().is_dir() {
                    walk(&entry.path(), out);
                } else if entry.path().extension().is_some_and(|x| x == "wav") {
                    out.push(name);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.dir.path().join("music"), &mut out);
        out.sort();
        out
    }

    /// Per-job staging folders and retag scratch files left in the library.
    fn scratch_leftovers(&self) -> Vec<String> {
        fn walk(dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                if name == ".burrata-staging" {
                    for job in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                        let job_name = job.file_name().to_string_lossy().into_owned();
                        // Journals and caches are not per-job transfer folders.
                        if uuid::Uuid::parse_str(&job_name).is_ok() {
                            out.push(format!(".burrata-staging/{job_name}"));
                        }
                    }
                } else if name.starts_with(".burrata-retag-")
                    || name.starts_with(".burrata-autotag-")
                {
                    out.push(name);
                } else if path.is_dir() {
                    walk(&path, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.dir.path().join("music"), &mut out);
        out
    }

    async fn finish(self) {
        self.daemon.shutdown().await;
        self.server.abort();
    }
}

fn op_id(value: &Value) -> String {
    value["operationId"].as_str().unwrap().to_owned()
}

// ---------------------------------------------------------------- tests

#[tokio::test(flavor = "multi_thread")]
async fn single_track_search_pick_and_download() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");

    // Read tokens can search; the result is ranked and path free.
    let found = h
        .read_only("find_download_candidates", json!({"trackId": track.id}))
        .await
        .unwrap();
    assert_eq!(found["providers"], json!(["slskd"]));
    assert_eq!(found["autoPick"], false);
    let items = found["items"].as_array().unwrap();
    assert!(!items.is_empty(), "{found}");
    let recommended = found["recommended"].as_str().expect("a recommended source");
    let chosen = items
        .iter()
        .find(|row| row["candidate"]["id"] == recommended)
        .unwrap()["candidate"]
        .clone();
    assert!(chosen["title"].as_str().unwrap().contains("Track One"));

    // Neither a candidate nor auto, with auto-pick off: refused.
    assert_eq!(
        h.full("enqueue_download", json!({"trackId": track.id}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    // The client's pick is queued and recorded as a server download.
    let queued = h
        .full(
            "enqueue_download",
            json!({"trackId": track.id, "candidate": chosen}),
        )
        .await
        .unwrap();
    assert_eq!(queued["destination"], "server");
    assert_eq!(queued["pickedBy"], "client");
    assert_eq!(queued["job"]["destination"], "server");
    let job_id = queued["job"]["id"].as_str().unwrap().to_owned();
    h.wait_job(&job_id, "completed").await;
    assert_eq!(
        h.music_files(),
        1,
        "the file was organised into the library"
    );
    let job = h.store().get_job(&job_id).unwrap();
    assert_eq!(job.track.provenance["downloadDestination"], "server");
    #[cfg(target_os = "linux")]
    {
        h.daemon.service.ctx.shutdown_workers().await;
        fn all_audio(dir: &Path) -> usize {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    let path = e.path();
                    if path.is_dir() {
                        all_audio(&path)
                    } else {
                        usize::from(
                            path.extension().is_some_and(|x| x == "wav" || x == "part")
                                || path.file_name().unwrap() == "claimed",
                        )
                    }
                })
                .sum()
        }
        assert_eq!(
            all_audio(&h.dir.path().join("music")) + all_audio(&h.slskd.downloads),
            1
        );
        assert!(h.store().pending_purges(None).unwrap().is_empty());
        assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 1);
        assert_eq!(h.slskd.deletes.load(Ordering::SeqCst), 0);
    }
    h.finish().await;
}

/// Junco direct-library mode: a track submitted by a remote client is placed
/// in the existing music root, Jellyfin confirms the exact indexed path, and
/// Lidarr is not needed. The submitting client disconnects while the transfer
/// is held.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn direct_library_track_survives_client_disconnect_and_confirms_exact_jellyfin_path() {
    const JELLYFIN_KEY: &str = "fake-jellyfin-key";
    let h = Harness::start().await;
    let track = h.save_track(1, TITLES[0]);
    let music = std::fs::canonicalize(h.dir.path().join("music")).unwrap();
    let music_text = music.to_string_lossy().into_owned();
    let mut settings = h.store().settings().unwrap();
    settings.music_directory = music_text.clone();
    h.store().save_settings(&settings).unwrap();
    let expected = burrata_providers::media::publication_directory(
        &music,
        &track,
        DownloadLayout::LidarrJellyfin,
        None,
    )
    .join(format!(
        "{}.wav",
        burrata_providers::media::direct_library_publication_stem(&track)
    ));
    let expected_text = expected.to_string_lossy().into_owned();
    let (jellyfin_url, jellyfin, jellyfin_server) = fake_jellyfin(&expected).await;

    // save_library_connectors legitimately returns the configured folder path,
    // so call it without the harness's path-free result check.
    let configured: Value = h
        .client
        .post(format!("{}/v1/call", h.base))
        .bearer_auth(&h.daemon.tokens.full)
        .json(&json!({
            "name": "save_library_connectors",
            "arguments": {
                "settings": {
                    "lidarr": {
                        "enabled": false,
                        "url": "",
                        "importMode": "copy",
                        "stagingFolder": ""
                    },
                    "jellyfin": {"enabled": true, "url": jellyfin_url},
                    "extrasFolder": "",
                    "directLibraryFolder": music_text,
                    "jellyfinLibraryFolder": ""
                },
                "jellyfinApiKey": JELLYFIN_KEY
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(configured["isError"], json!(true), "{configured}");

    // Hold the remote transfer so the client can leave while the job is live.
    h.slskd.mode.store(HOLD, Ordering::SeqCst);
    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .unwrap();
    let body: Value = client
        .post(format!("{}/v1/call", h.base))
        .bearer_auth(&h.daemon.tokens.full)
        .json(&json!({
            "name": "download_on_server",
            "arguments": {"kind": "track", "trackId": track.id}
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(body["isError"], json!(true), "{body}");
    let started = body["structuredContent"]["result"].clone();
    let operation_id = op_id(&started);
    // No HTTP client remains for the rest of the test.
    drop(client);

    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while h.slskd.holds.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < until,
            "the worker never polled the held transfer"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    h.slskd.mode.store(OK, Ordering::SeqCst);

    let done = h
        .wait_operation(&operation_id, &["completed", "partial", "failed"])
        .await;
    assert_eq!(done["state"], "completed", "{done}");
    let job_id = done["tracks"][0]["jobId"]
        .as_str()
        .expect("the operation recorded its track job")
        .to_owned();
    let handoff = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(row) = h.store().download_import(&job_id).unwrap() {
                if row["done"] == true {
                    break row;
                }
                if let Some(attempt) = row["attempt"].as_str() {
                    if let Ok(text) = h.store().download_handoff(attempt) {
                        let manifest: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        assert!(
                            manifest["phase"] != "Failed"
                                && manifest["result"]["status"] != "failed",
                            "direct-library handoff failed: {manifest}"
                        );
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("direct-library handoff did not finish");
    let attempt = handoff["attempt"].as_str().unwrap();
    let manifest: Value =
        serde_json::from_str(&h.store().download_handoff(attempt).unwrap()).unwrap();
    assert_eq!(manifest["phase"], "Completed", "{manifest}");
    assert_eq!(manifest["result"]["status"], "available", "{manifest}");
    assert_eq!(manifest["result"]["jellyfin"], "verified", "{manifest}");
    assert_eq!(
        manifest["files"][0]["confirmed"].as_str(),
        Some(expected_text.as_str())
    );
    assert_eq!(
        manifest["result"]["libraryPaths"],
        json!([expected_text.clone()])
    );

    // The sanitized operation status exposes the handoff verdict, not paths.
    let finished = h
        .read_only(
            "get_download_operation",
            json!({"operationId": operation_id.clone()}),
        )
        .await
        .unwrap();
    assert_eq!(
        finished["tracks"][0]["importStatus"], "available",
        "{finished}"
    );
    assert_eq!(finished["tracks"][0]["jellyfin"], "verified", "{finished}");
    assert_eq!(finished["tracks"][0]["importDone"], true, "{finished}");

    let calls = jellyfin.calls.lock().unwrap().clone();
    let posts: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "POST" && call.path == "/Library/Media/Updated")
        .collect();
    assert_eq!(posts.len(), 1, "{calls:?}");
    assert_eq!(
        posts[0].body["Updates"],
        json!([{"Path": expected_text.clone(), "UpdateType": "Created"}])
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.path == "/Library/Refresh")
            .count(),
        0,
        "exact path notification must not fall back to a full refresh: {calls:?}"
    );
    let items: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "GET" && call.path == "/Items")
        .collect();
    assert_eq!(items.len(), 2, "{calls:?}");
    let first_post = calls
        .iter()
        .position(|call| call.path == "/Library/Media/Updated")
        .unwrap();
    let first_get = calls.iter().position(|call| call.path == "/Items").unwrap();
    assert!(first_post < first_get, "{calls:?}");

    h.daemon.service.ctx.shutdown_workers().await;
    let job = h.store().get_job(&job_id).unwrap();
    assert_eq!(job.output_path.as_deref(), Some(expected_text.as_str()));
    assert_eq!(h.music_names(), ["01 - Track One.wav"]);
    let asset = h
        .store()
        .get_asset_by_path(&expected_text)
        .unwrap()
        .expect("the published file is registered");
    assert_eq!(asset.path, expected_text);
    assert_eq!(
        burrata_core::safe_copy::digest(&expected).unwrap(),
        asset.hash
    );
    assert!(h.store().pending_purges(None).unwrap().is_empty());
    assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 1);
    assert_eq!(h.slskd.deletes.load(Ordering::SeqCst), 0);

    jellyfin_server.abort();
    h.finish().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn soulseek_sharing_is_off_by_default_and_shares_only_hard_links() {
    use std::os::unix::fs::MetadataExt;
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let found = h
        .read_only("find_download_candidates", json!({"trackId": track.id}))
        .await
        .unwrap();
    let recommended = found["recommended"].as_str().unwrap();
    let chosen = found["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["candidate"]["id"] == recommended)
        .unwrap()["candidate"]
        .clone();
    let queued = h
        .full(
            "enqueue_download",
            json!({"trackId": track.id, "candidate": chosen}),
        )
        .await
        .unwrap();
    h.wait_job(queued["job"]["id"].as_str().unwrap(), "completed")
        .await;
    let farm = h.dir.path().join("music").join(".burrata-share");
    let library_file = h.store().list_assets().unwrap().remove(0).path;

    let status = h.read_only("get_soulseek_share", json!({})).await.unwrap();
    assert_eq!(
        (status["mode"].as_str(), status["linkedFiles"].as_u64()),
        (Some("off"), Some(0))
    );
    assert!(!farm.exists(), "nothing is shared until the user chooses");

    // A preview changes nothing.
    h.full(
        "set_soulseek_share",
        json!({"mode": "library", "dryRun": true}),
    )
    .await
    .unwrap();
    assert!(!farm.exists());

    // Chosen with an unknown track shares nothing; the real track is linked, not copied.
    let none = h
        .full(
            "set_soulseek_share",
            json!({"mode": "chosen", "trackIds": ["nope"]}),
        )
        .await
        .unwrap();
    assert_eq!(none["linkedFiles"], 0);
    let some = h
        .full("set_soulseek_share", json!({"mode": "chosen", "trackIds": [h.store().list_assets().unwrap()[0].recording_id.clone()]}))
        .await
        .unwrap();
    assert_eq!(some["linkedFiles"], 1, "{some}");
    let linked: Vec<_> = walk_files(&farm);
    assert_eq!(linked.len(), 1);
    assert_eq!(
        std::fs::metadata(&linked[0]).unwrap().ino(),
        std::fs::metadata(&library_file).unwrap().ino()
    );

    // Single tracks are added and removed without resending the set.
    let recording = h.store().list_assets().unwrap()[0].recording_id.clone();
    let removed = h
        .full(
            "set_soulseek_share",
            json!({"removeTrackIds": [recording.clone()]}),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            removed["linkedFiles"].as_u64(),
            removed["chosenTracks"].as_u64()
        ),
        (Some(0), Some(0))
    );
    let added = h
        .full(
            "set_soulseek_share",
            json!({"addTrackIds": [recording.clone()]}),
        )
        .await
        .unwrap();
    assert_eq!(added["linkedFiles"], 1);
    assert_eq!(added["chosen"], json!([recording]));
    // Editing single tracks while sharing the whole library is refused, not guessed.
    h.full("set_soulseek_share", json!({"mode": "library"}))
        .await
        .unwrap();
    assert_eq!(
        h.full("set_soulseek_share", json!({"addTrackIds": ["x"]}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.full("set_soulseek_share", json!({"mode": "chosen"}))
        .await
        .unwrap();

    // A retag replaces the library file by rename. The share follows on its own: the
    // background refresher sees the library write and relinks, with no tool call.
    let asset = h.store().list_assets().unwrap().remove(0);
    let replacement = Path::new(&asset.path).with_file_name(".replacement.tmp");
    std::fs::write(&replacement, b"retagged bytes").unwrap();
    std::fs::rename(&replacement, &asset.path).unwrap();
    // The library write that goes with a retag, re-saved unchanged: it fires the same feed.
    h.store().save_asset(&asset).unwrap();
    let relinked = async {
        loop {
            if linked
                .first()
                .is_some_and(|link| std::fs::read(link).is_ok_and(|b| b == b"retagged bytes"))
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(40), relinked)
        .await
        .expect("the share followed the library change without a tool call");

    // Whole library, then off: the links go, the library file stays.
    let all = h
        .full("set_soulseek_share", json!({"mode": "library"}))
        .await
        .unwrap();
    assert_eq!(all["linkedFiles"], 1);
    let off = h
        .full("set_soulseek_share", json!({"mode": "off"}))
        .await
        .unwrap();
    assert_eq!(off["linkedFiles"], 0);
    assert!(!farm.exists());
    assert!(Path::new(&library_file).is_file());
    h.daemon.service.ctx.shutdown_workers().await;
    h.finish().await;
}

#[cfg(unix)]
fn walk_files(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                walk_files(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_pick_dry_run_and_idempotent_replay() {
    let h = Harness::start().await;
    let track = h.save_track(2, "Track Two");

    // Dry run picks a source but queues nothing.
    let dry = h
        .envelope(json!({"name":"enqueue_download","arguments":{"trackId":track.id,"auto":true},"dryRun":true}))
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["planned"]["pickedBy"], "auto");
    assert!(dry["planned"]["candidate"]["title"]
        .as_str()
        .unwrap()
        .contains("Track Two"));
    assert!(h.store().list_jobs().unwrap().is_empty());
    assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 0);

    // The same keyed call twice queues one job.
    let call = json!({"name":"enqueue_download","arguments":{"trackId":track.id,"auto":true},"idempotencyKey":"auto-once"});
    let first = h.envelope(call.clone()).await.unwrap();
    let second = h.envelope(call).await.unwrap();
    assert_eq!(first["job"]["id"], second["job"]["id"]);
    assert_eq!(first["pickedBy"], "auto");
    assert_eq!(h.store().list_jobs().unwrap().len(), 1);
    h.wait_job(first["job"]["id"].as_str().unwrap(), "completed")
        .await;

    // The user's auto-pick setting makes "no candidate" mean auto.
    let other = h.save_track(3, "Track Three");
    let mut settings = h.store().settings().unwrap();
    settings.auto_pick_download_source = true;
    h.store().save_settings(&settings).unwrap();
    let found = h
        .read_only("find_download_candidates", json!({"trackId": other.id}))
        .await
        .unwrap();
    assert_eq!(found["autoPick"], true);
    let queued = h
        .full("enqueue_download", json!({"trackId": other.id}))
        .await
        .unwrap();
    assert_eq!(queued["pickedBy"], "auto");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_recording_does_not_need_a_cached_desktop_id() {
    let h = Harness::start().await;
    let args = json!({"kind":"track","tracks":[{"artist":"Fixture Artist","title":TITLES[0],"trackNumber":1,"album":"Fixture Album","durationSeconds":2}]});
    let started = h.full("download_on_server", args).await.unwrap();
    let id = op_id(&started);
    let done = h
        .wait_operation(&id, &["completed", "partial", "failed"])
        .await;
    assert_eq!(done["state"], "completed", "{done}");
    let linked = h
        .read_only("list_download_operations", json!({"linked":true}))
        .await
        .unwrap();
    assert_eq!(
        linked["items"][0]["tracks"][0]["recording"]["title"],
        TITLES[0]
    );
    h.assert_no_paths(&linked);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn server_tools_take_a_track_id_of_any_length_and_name_the_accepted_sources() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let direct = h
        .read_only(
            "find_download_candidates",
            json!({"trackId": track.id, "providerId": "slskd"}),
        )
        .await
        .unwrap();
    let through_server_tool = h
        .read_only(
            "find_server_candidates",
            json!({"trackId": track.id, "providerId": "slskd"}),
        )
        .await
        .unwrap();

    // The server tool returns display-only offers. Compare the same candidates
    // and scores across both tools, allowing equally scored rows to swap ranks.
    let direct_facts: std::collections::BTreeMap<_, _> = direct["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["candidate"]["id"].as_str().unwrap().to_owned(),
                row["score"].as_f64().unwrap(),
            )
        })
        .collect();
    let server_facts = |result: &Value| {
        let items = result["items"].as_array().unwrap();
        assert_eq!(items.len(), TITLES.len());
        let mut facts = std::collections::BTreeMap::new();
        for item in items {
            assert!(item["key"].is_string(), "{item}");
            assert_eq!(item["provider"], "slskd");
            let source = item["source"].as_object().unwrap();
            assert!(!source.contains_key("search_id"), "{item}");
            let filename = source["filename"].as_str().unwrap();
            assert!(!filename.contains(['/', '\\']), "{item}");
            let id = item["id"].as_str().unwrap().to_owned();
            let score = item["score"].as_f64().unwrap();
            assert!(facts.insert(id, score).is_none(), "{item}");
        }
        facts
    };
    let through_server_facts = server_facts(&through_server_tool);
    assert_eq!(through_server_facts, direct_facts);
    assert_eq!(
        h.read_only(
            "find_server_candidates",
            json!({"trackId": "no-such-track", "providerId": "slskd"}),
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    // download_on_server takes one trackId and starts the operation.
    let dry = h
        .full(
            "download_on_server",
            json!({"kind":"track","trackId":track.id,"dryRun":true}),
        )
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true, "{dry}");
    // `source` is the documented name and soulseek is accepted for slskd.
    let named = h
        .read_only(
            "find_server_candidates",
            json!({"trackId": track.id, "source": "soulseek"}),
        )
        .await
        .unwrap();
    assert_eq!(server_facts(&named), through_server_facts);
    // A 36 character recording ID in providerId is rejected as an unknown source.
    let uuid = "0f6d1a52-4b0e-4f3a-9a3e-6a1f2d0c9b11";
    let wrong = h
        .read_only(
            "find_server_candidates",
            json!({"trackId": track.id, "providerId": uuid}),
        )
        .await;
    assert_eq!(wrong.unwrap_err(), "INVALID_ARGUMENT");
    // The status tool answers on a standalone server.
    let status = h
        .read_only("download_server_status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["role"], "server");
    assert_eq!(status["reachable"], true);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn album_of_three_tracks_downloads_with_progress_events() {
    let h = Harness::start().await;
    let tracks = h.album();
    let ids: Vec<&str> = tracks.iter().map(|t| t.id.as_str()).collect();

    let dry = h
        .envelope(json!({"name":"download_album","arguments":{"trackIds":ids},"dryRun":true}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["tracks"].as_array().unwrap().len(), 3);
    assert_eq!(dry["planned"]["destination"], "server");
    assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 0);

    let started = h
        .full(
            "download_album",
            json!({"trackIds": ids, "name": "Fixture Album"}),
        )
        .await
        .unwrap();
    assert_eq!(started["kind"], "album");
    assert_eq!(started["destination"], "server");
    assert_eq!(started["reused"], false);
    let id = op_id(&started);
    let done = h
        .wait_operation(&id, &["completed", "partial", "failed"])
        .await;
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(done["counts"]["completed"], 3);
    assert_eq!(done["tracks"].as_array().unwrap().len(), 3);
    for track in done["tracks"].as_array().unwrap() {
        assert_eq!(track["state"], "completed");
        assert_eq!(track["job"]["state"], "completed");
    }
    assert_eq!(h.music_files(), 3);
    let listed = h
        .read_only("list_download_operations", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["items"][0]["operationId"], id);

    // Progress was published on the event stream, without host paths.
    let response = h
        .client
        .get(format!(
            "{}/v1/events?since=0&names=download-operation",
            h.base
        ))
        .bearer_auth(&h.daemon.tokens.read_only)
        .send()
        .await
        .unwrap();
    let mut stream = response.bytes_stream();
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !(text.contains("\"completed\"") && text.contains(&id)) {
        let chunk = tokio::time::timeout_at(deadline, stream.next())
            .await
            .expect("operation events within 10 s")
            .expect("stream open")
            .unwrap();
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(text.contains("download-operation"));
    for private in h.private_paths() {
        assert!(!text.contains(&private), "{private} leaked in events");
    }
    drop(stream);

    // The same request under the operation's id is the same operation.
    let again = h
        .full(
            "download_album",
            json!({"trackIds": ids, "name": "Fixture Album", "operationId": id}),
        )
        .await
        .unwrap();
    assert_eq!(again["reused"], true);
    assert_eq!(again["operationId"], id);
    // A different request under it conflicts.
    assert_eq!(
        h.full(
            "download_album",
            json!({"trackIds": [ids[0]], "operationId": id})
        )
        .await
        .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    let fixed = uuid::Uuid::new_v4().to_string();
    let args = json!({"trackIds": [ids[0]], "operationId": fixed});
    let a = h.full("download_album", args.clone()).await.unwrap();
    let b = h.full("download_album", args).await.unwrap();
    assert_eq!(a["operationId"], b["operationId"]);
    assert_eq!(b["reused"], true);
    assert_eq!(
        h.full(
            "download_album",
            json!({"trackIds": [ids[1]], "operationId": fixed})
        )
        .await
        .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn album_files_use_the_real_track_number_and_no_scratch_is_left_behind() {
    let h = Harness::start().await;
    // A catalog row without a track number (as a search result has): the
    // number comes from the source's own file name, not a default of 01.
    let tracks: Vec<Track> = TITLES
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let mut track = h.save_track(i as u32 + 1, title);
            track.track_number = None;
            h.store().save_track(&track).unwrap();
            track
        })
        .collect();
    let ids: Vec<&str> = tracks.iter().map(|t| t.id.as_str()).collect();
    let started = h
        .full(
            "download_album",
            json!({"trackIds": ids, "name": "Numbered"}),
        )
        .await
        .unwrap();
    let done = h
        .wait_operation(&op_id(&started), &["completed", "partial", "failed"])
        .await;
    assert_eq!(done["state"], "completed", "{done}");
    let names = h.music_names();
    assert_eq!(names.len(), 3, "no duplicate files: {names:?}");
    for (index, title) in TITLES.iter().enumerate() {
        let prefix = format!("{:02} - ", index + 1);
        assert!(
            names
                .iter()
                .any(|n| n.starts_with(&prefix) && n.contains(title)),
            "{title} should be numbered {prefix}: {names:?}"
        );
    }
    // Let background analysis and tagging settle. The songs are tagged one after another, so the
    // folder is also free of scratch for a moment between two of them: wait until it stays so.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let mut clear = 0;
    let mut scratch = Vec::new();
    while clear < 6 && tokio::time::Instant::now() < deadline {
        scratch = h.scratch_leftovers();
        clear = if scratch.is_empty() { clear + 1 } else { 0 };
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(clear, 6, "scratch left behind: {scratch:?}");
    assert_eq!(h.music_names().len(), 3);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_download_ends_the_operation_with_a_reason_and_cleans_its_staging() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    h.slskd.mode.store(FAIL, Ordering::SeqCst);
    let started = h
        .full(
            "download_album",
            json!({"trackIds": [track.id], "name": "Doomed"}),
        )
        .await
        .unwrap();
    let done = h
        .wait_operation(&op_id(&started), &["completed", "partial", "failed"])
        .await;
    assert_eq!(done["state"], "failed", "{done}");
    let entry = &done["tracks"][0];
    assert_eq!(entry["state"], "failed", "{done}");
    assert!(
        !entry["reason"].as_str().unwrap_or("").is_empty(),
        "a failed track records why: {done}"
    );
    assert_eq!(h.scratch_leftovers(), Vec::<String>::new());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn album_uses_client_picks_and_skips_unpicked_tracks_when_not_auto() {
    let h = Harness::start().await;
    let tracks = h.album();
    let found = h
        .full("find_download_candidates", json!({"trackId": tracks[0].id}))
        .await
        .unwrap();
    let pick = found["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["candidate"]["title"]
                .as_str()
                .unwrap()
                .contains("Track One")
        })
        .unwrap()["candidate"]
        .clone();
    let started = h
        .full(
            "download_album",
            json!({
                "trackIds": [tracks[0].id, tracks[1].id],
                "auto": false,
                "picks": [{"trackId": tracks[0].id, "candidate": pick}]
            }),
        )
        .await
        .unwrap();
    let done = h
        .wait_operation(&op_id(&started), &["completed", "partial", "failed"])
        .await;
    assert_eq!(done["state"], "partial", "{done}");
    // The operation state follows the jobs; the per-track entries catch up a moment later.
    let mut done = done;
    for _ in 0..40 {
        if done["tracks"][0]["state"] == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        done = h
            .read_only(
                "get_download_operation",
                json!({"operationId": op_id(&started)}),
            )
            .await
            .unwrap();
    }
    assert_eq!(done["tracks"][0]["state"], "completed", "{done}");
    assert_eq!(done["tracks"][1]["state"], "skipped");
    assert!(done["tracks"][1]["reason"]
        .as_str()
        .unwrap()
        .contains("choice"));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn playlist_downloads_with_its_playlist_context() {
    let h = Harness::start().await;
    let tracks = h.album();
    let playlist = h
        .full("create_playlist", json!({"name": "Road Trip"}))
        .await
        .unwrap();
    let playlist_id = playlist["playlistId"].as_str().unwrap().to_owned();
    h.full(
        "add_tracks_to_playlist",
        json!({"playlistId": playlist_id, "trackIds": [tracks[0].id, tracks[2].id]}),
    )
    .await
    .unwrap();
    assert_eq!(
        h.full("download_playlist", json!({"playlistId": "missing"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    let started = h
        .full("download_playlist", json!({"playlistId": playlist_id}))
        .await
        .unwrap();
    assert_eq!(started["kind"], "playlist");
    assert_eq!(started["name"], "Road Trip");
    let done = h
        .wait_operation(&op_id(&started), &["completed", "partial", "failed"])
        .await;
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(done["tracks"].as_array().unwrap().len(), 2);
    let job = h
        .store()
        .get_job(done["tracks"][0]["jobId"].as_str().unwrap())
        .unwrap();
    assert_eq!(job.playlist_context.unwrap().name, "Road Trip");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_stops_an_operation_and_its_downloads() {
    let h = Harness::start().await;
    let tracks = h.album();
    h.slskd.mode.store(HOLD, Ordering::SeqCst);
    let ids: Vec<&str> = tracks.iter().map(|t| t.id.as_str()).collect();
    let started = h
        .full("download_album", json!({"trackIds": ids}))
        .await
        .unwrap();
    let id = op_id(&started);
    let running = h.wait_operation(&id, &["downloading"]).await;
    assert!(running["counts"]["queued"].as_u64().unwrap() >= 1);

    let cancelled = h
        .full("cancel_download_operation", json!({"operationId": id}))
        .await
        .unwrap();
    assert!(
        ["cancelled", "downloading"].contains(&cancelled["state"].as_str().unwrap()),
        "{cancelled}"
    );
    let done = h.wait_operation(&id, &["cancelled"]).await;
    for track in done["tracks"].as_array().unwrap() {
        assert_eq!(track["state"].as_str().unwrap().len() > 0, true);
        if let Some(job) = track["job"].as_object() {
            assert_eq!(job["state"], "cancelled", "{done}");
        }
    }
    assert_eq!(h.music_files(), 0);
    assert_eq!(
        h.full(
            "cancel_download_operation",
            json!({"operationId": uuid::Uuid::new_v4().to_string()})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_direct_and_operation_retry_publish_once() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    h.slskd.mode.store(FAIL, Ordering::SeqCst);
    let started = h
        .full("download_album", json!({"trackIds":[track.id]}))
        .await
        .unwrap();
    let op = op_id(&started);
    let failed = h.wait_operation(&op, &["failed"]).await;
    let job = failed["tracks"][0]["jobId"].as_str().unwrap().to_owned();
    h.slskd.mode.store(OK, Ordering::SeqCst);
    let (direct, operation) = tokio::join!(
        h.full("retry_download", json!({"jobId":job})),
        h.full("retry_download_operation", json!({"operationId":op}))
    );
    assert!(direct.is_ok() || operation.is_ok());
    h.wait_job(&job, "completed").await;
    let mut h = h.restart().await;
    for boot in 0..2 {
        if boot > 0 {
            h = h.restart().await;
        }
        let completed = h.store().get_job(&job).unwrap();
        assert_eq!(completed.state, "completed");
        let path = completed.output_path.unwrap();
        let asset = h.store().get_asset_by_path(&path).unwrap().unwrap();
        assert_eq!(
            burrata_core::safe_copy::digest(Path::new(&path)).unwrap(),
            asset.hash
        );
        assert_eq!(h.music_files(), 1);
        assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 1);
        assert_eq!(h.slskd.deletes.load(Ordering::SeqCst), 0);
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_redoes_failed_downloads() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    h.slskd.mode.store(FAIL, Ordering::SeqCst);
    let started = h
        .full("download_album", json!({"trackIds": [track.id]}))
        .await
        .unwrap();
    let id = op_id(&started);
    let failed = h.wait_operation(&id, &["failed", "partial"]).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(h.music_files(), 0);

    h.slskd.mode.store(OK, Ordering::SeqCst);
    let preview = h
        .envelope(
            json!({"name":"retry_download_operation","arguments":{"operationId":id},"dryRun":true}),
        )
        .await
        .unwrap();
    assert_eq!(preview["planned"]["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(h.music_files(), 0, "a dry run changes nothing");
    h.full("retry_download_operation", json!({"operationId": id}))
        .await
        .unwrap();
    let done = h.wait_operation(&id, &["completed"]).await;
    assert_eq!(done["counts"]["completed"], 1);
    assert_eq!(h.music_files(), 1);
    assert_eq!(
        h.full("retry_download_operation", json!({"operationId": id}))
            .await
            .unwrap_err(),
        "OPERATION_FAILED",
        "nothing is left to retry"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn read_tokens_search_but_cannot_download_and_destinations_are_checked() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    for (tool, args) in [
        (
            "enqueue_download",
            json!({"trackId": track.id, "auto": true}),
        ),
        ("download_album", json!({"trackIds": [track.id]})),
        ("download_playlist", json!({"playlistId": "x"})),
        (
            "cancel_download_operation",
            json!({"operationId": uuid::Uuid::new_v4().to_string()}),
        ),
        (
            "retry_download_operation",
            json!({"operationId": uuid::Uuid::new_v4().to_string()}),
        ),
    ] {
        assert_eq!(
            h.read_only(tool, args).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    for (tool, args) in [
        ("find_download_candidates", json!({"trackId": track.id})),
        ("list_download_operations", json!({})),
    ] {
        assert!(h.read_only(tool, args).await.is_ok(), "{tool}");
    }
    assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 0);

    // The daemon downloads to the server; a device download is the client's own.
    for tool in ["enqueue_download", "download_album"] {
        let args = if tool == "enqueue_download" {
            json!({"trackId": track.id, "auto": true, "destination": "device"})
        } else {
            json!({"trackIds": [track.id], "destination": "device"})
        };
        assert_eq!(
            h.full(tool, args).await.unwrap_err(),
            "INVALID_ARGUMENT",
            "{tool}"
        );
    }
    assert_eq!(
        h.full(
            "enqueue_download",
            json!({"trackId": track.id, "auto": true, "destination": "cloud"})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.full(
            "enqueue_download",
            json!({"trackId": "local:missing", "auto": true})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    assert!(h.store().list_jobs().unwrap().is_empty());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn post_download_hook_gets_one_album_event_with_all_files() {
    use burrata_service::connectors::{
        DownloadKind, ImportStatus, PostDownloadEvent, PostDownloadHook, PostDownloadOutcome,
    };
    struct Seen(Mutex<Vec<PostDownloadEvent>>);
    impl PostDownloadHook for Seen {
        fn on_download_finished<'a>(
            &'a self,
            event: PostDownloadEvent,
        ) -> burrata_service::BoxFuture<'a, PostDownloadOutcome> {
            let job_id = event.job_id.clone();
            self.0.lock().unwrap().push(event);
            Box::pin(async move {
                PostDownloadOutcome {
                    job_id,
                    status: ImportStatus::Skipped,
                    message: None,
                    library_paths: Vec::new(),
                    jellyfin: "disabled",
                }
            })
        }
    }
    let h = Harness::start().await;
    let seen = Arc::new(Seen(Mutex::new(Vec::new())));
    h.daemon.service.ctx.downloads.add_hook(seen.clone());
    let tracks = h.album();
    let started = h
        .full(
            "download_album",
            json!({"trackIds": [tracks[0].id, tracks[1].id]}),
        )
        .await
        .unwrap();
    h.wait_operation(&op_id(&started), &["completed"]).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while seen.0.lock().unwrap().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "hook never ran");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    let events = seen.0.lock().unwrap();
    assert_eq!(events.len(), 1, "once per album");
    assert_eq!(events[0].kind, DownloadKind::Album);
    assert_eq!(events[0].paths.len(), 2);
    assert!(events[0].paths.iter().all(|p| p.is_file()));
    drop(events);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn organize_moves_a_download_and_undo_restores_it() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let started = h
        .full("download_album", json!({"trackIds": [track.id]}))
        .await
        .unwrap();
    h.wait_operation(&op_id(&started), &["completed"]).await;
    let nested = h
        .dir
        .path()
        .join("music/Fixture Artist/Fixture Album/01 - Track One.wav");
    assert!(nested.is_file());

    // Nothing to move while the layout still matches.
    let aligned = h
        .read_only("preview_organize_downloads", json!({}))
        .await
        .unwrap();
    assert_eq!(aligned["movable"], 0, "{aligned}");

    // A flat layout wants the file at the library root.
    let mut settings = h.store().settings().unwrap();
    settings.download_layout = burrata_core::models::DownloadLayout::Flat;
    h.store().save_settings(&settings).unwrap();
    let preview = h
        .read_only("preview_organize_downloads", json!({}))
        .await
        .unwrap();
    assert_eq!(preview["movable"], 1, "{preview}");
    let row = &preview["rows"][0];
    assert_eq!(row["status"], "ready");
    assert_eq!(
        row["from"],
        "Fixture Artist/Fixture Album/01 - Track One.wav"
    );
    assert!(!row["to"].as_str().unwrap().contains('/'));
    let moved_to = h.dir.path().join("music").join(row["to"].as_str().unwrap());
    let preview_id = preview["previewId"].as_str().unwrap().to_owned();

    // Read tokens cannot apply; an unknown preview is refused; a dry run counts.
    assert_eq!(
        h.read_only("start_organize_downloads", json!({"previewId": preview_id}))
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    assert_eq!(
        h.full("start_organize_downloads", json!({"previewId": "nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    let dry = h
        .envelope(json!({"name":"start_organize_downloads","arguments":{"previewId":preview_id},"dryRun":true}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["moves"], 1);
    assert!(nested.is_file(), "a dry run moves nothing");

    let wait_idle = || async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let status = h
                .read_only("get_organize_downloads", json!({}))
                .await
                .unwrap();
            if status["progress"]["running"] == false {
                return status["progress"].clone();
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "organize never finished"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    // The finished download may still be retagging or being analysed for a
    // moment; the batch skips busy files, so apply again until it moves.
    let mut done = Value::Null;
    for _ in 0..20 {
        h.full("start_organize_downloads", json!({"previewId": preview_id}))
            .await
            .unwrap();
        done = wait_idle().await;
        if done["moved"] == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(done["moved"], 1, "{done}");
    assert!(!nested.exists());
    assert!(moved_to.is_file());

    h.full("start_organize_downloads", json!({"undo": true}))
        .await
        .unwrap();
    let undone = wait_idle().await;
    assert_eq!(undone["moved"], 1, "{undone}");
    assert!(nested.is_file(), "undo restores the original place");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn slskd_admin_tools_are_tiered_hide_paths_and_refuse_unmanaged_services() {
    let h = Harness::start().await;
    let shares = h.read_only("get_slskd_shares", json!({})).await.unwrap();
    assert_eq!(shares["managed"], false);
    assert_eq!(shares["canEdit"], false);
    assert_eq!(shares["shares"][0]["alias"], "Music");
    assert!(!shares.to_string().contains("/srv/secret"), "{shares}");
    let settings = h
        .read_only("get_managed_slskd_download_settings", json!({}))
        .await
        .unwrap();
    assert_eq!(settings["managed"], false);
    assert_eq!(settings["canEdit"], false);

    for (tool, args) in [
        ("rescan_slskd_shares", json!({})),
        (
            "add_managed_slskd_share",
            json!({"directoryPath": std::env::temp_dir().to_string_lossy()}),
        ),
        (
            "remove_managed_slskd_share",
            json!({"shareId": "0123456789abcdef"}),
        ),
        (
            "save_managed_slskd_download_settings",
            json!({"settings": {"slots": 4, "retryAttempts": 3, "retryDelayMs": 100,
                "retryMaxDelayMs": 200, "partialPolicy": "resume"}}),
        ),
    ] {
        assert_eq!(
            h.read_only(tool, args.clone()).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    // Rescan is a control action and works against the fake service.
    assert!(h.full("rescan_slskd_shares", json!({})).await.is_ok());
    // A service Burrata does not manage is never edited, dry run or not.
    for (tool, args) in [
        (
            "add_managed_slskd_share",
            json!({"directoryPath": std::env::temp_dir().to_string_lossy()}),
        ),
        (
            "remove_managed_slskd_share",
            json!({"shareId": "0123456789abcdef"}),
        ),
        (
            "save_managed_slskd_download_settings",
            json!({"settings": {"slots": 4, "retryAttempts": 3, "retryDelayMs": 100,
                "retryMaxDelayMs": 200, "partialPolicy": "resume"}}),
        ),
    ] {
        let real = h.full(tool, args.clone()).await.unwrap_err();
        assert_eq!(real, "OPERATION_FAILED", "{tool}");
        let dry = h
            .envelope(json!({"name": tool, "arguments": args, "dryRun": true}))
            .await
            .unwrap_err();
        assert_eq!(dry, "OPERATION_FAILED", "{tool} dry run");
    }
    assert_eq!(
        h.full(
            "save_managed_slskd_download_settings",
            json!({"settings": {"slots": 0, "retryAttempts": 3, "retryDelayMs": 100,
                "retryMaxDelayMs": 200, "partialPolicy": "resume"}})
        )
        .await
        .unwrap_err(),
        "OPERATION_FAILED"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn operations_survive_a_daemon_restart_and_can_be_retried() {
    let h = Harness::start().await;
    let tracks = h.album();
    let ids: Vec<&str> = tracks[1..].iter().map(|t| t.id.as_str()).collect();

    // A finished album is still listed, with its tracks, after a restart.
    let started = h
        .full(
            "download_album",
            json!({"trackIds": ids, "name": "Fixture Album"}),
        )
        .await
        .unwrap();
    let done_id = op_id(&started);
    h.wait_operation(&done_id, &["completed"]).await;
    assert_eq!(h.music_files(), 2);

    // An album whose downloads are stuck when the daemon stops.
    h.slskd.mode.store(HOLD, Ordering::SeqCst);
    let other = tracks[0].clone();
    let held = h
        .full(
            "download_album",
            json!({"trackIds": [other.id], "name": "Held"}),
        )
        .await
        .unwrap();
    let held_id = op_id(&held);
    h.wait_operation(&held_id, &["downloading"]).await;

    let h = h.restart().await;
    let listed = h
        .read_only("list_download_operations", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["total"], 2, "{listed}");
    let finished = h
        .read_only("get_download_operation", json!({"operationId": done_id}))
        .await
        .unwrap();
    assert_eq!(finished["state"], "completed", "{finished}");
    assert_eq!(finished["name"], "Fixture Album");
    assert_eq!(finished["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(finished["counts"]["completed"], 2);

    // The interrupted Soulseek transfer is taken up again without a retry, and its operation
    // follows it to the end.
    let resumed = h.wait_operation(&held_id, &["downloading"]).await;
    assert_eq!(resumed["tracks"][0]["interrupted"], false, "{resumed}");
    h.slskd.mode.store(OK, Ordering::SeqCst);
    let finished = h.wait_operation(&held_id, &["completed"]).await;
    assert_eq!(finished["counts"]["completed"], 1);
    assert_eq!(finished["tracks"][0]["state"], "completed", "{finished}");
    assert_eq!(h.music_files(), 3);

    // The same operation id is still recognised as the same request.
    let again = h
        .full(
            "download_album",
            json!({"trackIds": ids, "name": "Fixture Album", "operationId": done_id}),
        )
        .await
        .unwrap();
    assert_eq!(again["reused"], true);
    h.finish().await;
}

/// "Wait for Soulseek" on a server: a due request is searched for and downloaded, also one
/// that was being checked when the daemon stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_soulseek_request_is_checked_and_downloaded() {
    use burrata_providers::acquisition::DownloadWatchRequest;
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let mut settings = h.store().settings().unwrap();
    settings.soulseek_wait_for_source = true;
    h.store().save_settings(&settings).unwrap();
    let acquisition = h.daemon.service.ctx.acquisition.clone();
    let request = DownloadWatchRequest {
        track,
        output_profile: "source".into(),
        playlist_context: None,
        requires_lossless: false,
    };
    let watch = acquisition
        .queue_download_watch(request, &settings)
        .await
        .unwrap();
    // Stop while it is due and half checked, as a crash leaves it.
    h.daemon.service.ctx.shutdown_workers().await;
    let key = "soulseekDownloadWatches.v1";
    let mut saved = h.store().get_json_preference(key).unwrap().unwrap();
    saved[0]["state"] = json!("checking");
    saved[0]["nextCheck"] = json!(0);
    h.store().set_json_preference(key, &saved).unwrap();
    drop(acquisition);

    let h = h.restart().await;
    let until = tokio::time::Instant::now() + Duration::from_secs(60);
    let job = loop {
        let watches = h.daemon.service.ctx.acquisition.list_download_watches();
        let current = watches.unwrap().into_iter().find(|w| w.id == watch.id);
        if let Some(job) = current.and_then(|w| w.job_id) {
            break job;
        }
        assert!(tokio::time::Instant::now() < until, "never checked");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    h.wait_job(&job, "completed").await;
    assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 1);
    assert_eq!(h.music_files(), 1);
    h.finish().await;
}

/// The daemon runs a download on a task of its own: who asked must go with it. A device without
/// owner rights may download, but its songs never spend the owner's AI allowance, also on a retry
/// or after a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_remembers_that_its_caller_is_not_the_owner() {
    let h = Harness::start().await;
    let tracks = h.album();
    let request = |track: &Track| burrata_service::Request {
        name: "download_on_server".into(),
        arguments: json!({"kind": "track", "trackId": track.id}),
        principal: burrata_service::Principal::Full,
        dry_run: false,
        idempotency_key: None,
    };
    let service = &h.daemon.service;
    let registry = burrata_service::catalog::registry();
    let owner = registry.dispatch(service.as_ref(), &service.idempotency, request(&tracks[0]));
    let owner = op_id(&owner.await.unwrap());
    let other = registry.dispatch(service.as_ref(), &service.idempotency, request(&tracks[1]));
    let other = burrata_store::storage::NOT_OWNER.scope((), other).await;
    let other = op_id(&other.unwrap());
    h.wait_operation(&owner, &["completed"]).await;
    h.wait_operation(&other, &["completed"]).await;
    let h = h.restart().await;
    let mut marks = HashMap::new();
    for (id, _, saved) in h.store().list_download_operations().unwrap() {
        let saved: Value = serde_json::from_str(&saved).unwrap();
        marks.insert(
            id,
            saved["tracks"][0]["track"]["provenance"]["guestDownload"] == true,
        );
    }
    assert_eq!((marks[&owner], marks[&other]), (false, true));
    h.finish().await;
}

/// A download a guest started keeps away from the host's sign-ins, also when a restart takes it up.
#[tokio::test(flavor = "multi_thread")]
async fn a_guests_download_is_marked_to_leave_the_hosts_accounts_alone() {
    use burrata_store::storage::{GuestSearchScope, GUEST_CALLER};
    let h = Harness::start().await;
    let tracks = h.album();
    let request = |track: &Track| burrata_service::Request {
        name: "download_on_server".into(),
        arguments: json!({"kind": "track", "trackId": track.id}),
        principal: burrata_service::Principal::Full,
        dry_run: false,
        idempotency_key: None,
    };
    let service = &h.daemon.service;
    let registry = burrata_service::catalog::registry();
    let owner = registry.dispatch(service.as_ref(), &service.idempotency, request(&tracks[0]));
    let owner = op_id(&owner.await.unwrap());
    let guest = registry.dispatch(service.as_ref(), &service.idempotency, request(&tracks[1]));
    // A guest is refused without the rows the remote gate checked.
    let unchecked = registry.dispatch(service.as_ref(), &service.idempotency, request(&tracks[1]));
    assert!(GUEST_CALLER
        .scope(GuestSearchScope::default(), unchecked)
        .await
        .is_err());
    let guest = burrata_service::handlers::GUEST_DOWNLOAD_ROWS
        .scope(
            vec![tracks[1].clone()],
            GUEST_CALLER.scope(GuestSearchScope::default(), guest),
        )
        .await;
    let guest = op_id(&guest.unwrap());
    h.wait_operation(&guest, &["completed"]).await;
    h.wait_operation(&owner, &["completed"]).await;
    let h = h.restart().await;
    for (id, _, saved) in h.store().list_download_operations().unwrap() {
        let saved: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["withholdAccounts"], json!(id == guest), "{saved}");
    }
    h.finish().await;
}

/// Stopping the daemon stops its download workers: a transfer that finishes
/// afterwards is not touched by the stopped daemon (no staging move, no job
/// rewrite), and the job is left resumable.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_daemon_stops_its_download_workers() {
    let h = Harness::start().await;
    let tracks = h.album();
    h.slskd.mode.store(HOLD, Ordering::SeqCst);
    let started = h
        .full(
            "download_album",
            json!({"trackIds": [tracks[0].id], "name": "Held"}),
        )
        .await
        .unwrap();
    let op = op_id(&started);
    let status = h.wait_operation(&op, &["downloading"]).await;
    let job_id = status["tracks"][0]["jobId"].as_str().unwrap().to_owned();
    let store = h.daemon.service.ctx.store.clone();
    let slskd = h.slskd.clone();
    // The worker is really polling the held transfer (not just queued).
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while slskd.holds.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < until,
            "no HOLD poll was served"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let dir = h.dir.path().to_path_buf();
    let server = h.server;
    h.daemon.shutdown().await;
    // Workers are gone by the time shutdown returns.
    let job = store.get_job(&job_id).unwrap();
    assert_eq!(job.state, "interrupted", "{job:?}");
    // A host stop leaves the transfer (and its queue position) in slskd.
    assert_eq!(slskd.deletes.load(Ordering::SeqCst), 0);
    let polls = slskd.polls.load(Ordering::SeqCst);

    // The transfer would now complete; the stopped daemon must not notice.
    // A held transfer is re-polled every 5 s, so wait past one full interval.
    slskd.mode.store(OK, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(6500)).await;
    assert_eq!(
        slskd.polls.load(Ordering::SeqCst),
        polls,
        "a worker is still polling"
    );
    let after = store.get_job(&job_id).unwrap();
    assert_eq!(after.state, "interrupted", "{after:?}");
    assert!(!dir.join("music").join("Fixture Artist").exists());
    server.abort();
}

/// The user cancelling, unlike a host stop, removes the remote transfer.
#[tokio::test(flavor = "multi_thread")]
async fn a_user_cancel_removes_the_remote_transfer() {
    let h = Harness::start().await;
    let tracks = h.album();
    h.slskd.mode.store(HOLD, Ordering::SeqCst);
    let started = h
        .full(
            "download_album",
            json!({"trackIds": [tracks[0].id], "name": "Held"}),
        )
        .await
        .unwrap();
    let op = op_id(&started);
    h.wait_operation(&op, &["downloading"]).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while h.slskd.holds.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < until,
            "no HOLD poll was served"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    h.full("cancel_download_operation", json!({"operationId": op}))
        .await
        .unwrap();
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while h.slskd.deletes.load(Ordering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < until, "no remote removal");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operation_that_was_still_matching_resumes_after_a_restart() {
    let h = Harness::start().await;
    let tracks = h.album();
    let ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
    // Write the state a daemon leaves when it stops mid-match: nothing
    // matched yet. (A live daemon rewrites this row on every change.)
    let op = uuid::Uuid::new_v4().to_string();
    let saved = json!({
        "id": op, "kind": "album", "name": "Resumed",
        "createdAt": "2026-12-11T00:00:00Z", "signature": "x",
        "params": {"outputProfile": "source", "playlistContext": null, "sourceProvider": null, "auto": true},
        "cancelled": false,
        "tracks": tracks.iter().map(|t| json!({
            "track": t, "pick": null, "state": "matching",
            "jobId": null, "watchId": null, "reason": null, "provider": null
        })).collect::<Vec<_>>(),
    });
    h.store()
        .save_download_operation(&op, 1, &saved.to_string())
        .unwrap();
    assert_eq!(ids.len(), 3);
    let h = h.restart().await;
    let done = h.wait_operation(&op, &["completed"]).await;
    assert_eq!(done["name"], "Resumed");
    assert_eq!(done["counts"]["completed"], 3, "{done}");
    assert_eq!(h.music_files(), 3);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn match_identity_tool_and_the_download_paths_use_the_alias_lookup() {
    let h = Harness::start().await;
    // A local file's credits are complete: nothing to look up.
    let local = h.save_track(1, "Track One");
    let result = h
        .read_only(
            "prepare_download_match_identity",
            json!({"trackId": local.id}),
        )
        .await
        .unwrap();
    assert_eq!(result["aliasLookup"], false);

    // A MusicBrainz catalog track is eligible: the shared helper engages the
    // alias lookup (a cancelled caller shows it was consulted).
    let mut catalog = Track {
        id: "catalog:mb-alias".into(),
        provider: "catalog".into(),
        provider_id: "mb-alias".into(),
        source_url: "https://musicbrainz.org/release/00000000-0000-4000-8000-000000000001".into(),
        title: "Alias Song".into(),
        artist: "Fixture Artist".into(),
        provenance: json!({"catalogProvider": "musicbrainz"}),
        ..Default::default()
    };
    catalog.album = Some("Fixture Album".into());
    h.store().save_track(&catalog).unwrap();
    if burrata_providers::artist_alias_lookup::enabled() {
        let (stop, cancel) = tokio::sync::watch::channel(true);
        let outcome = burrata_service::download_ops::prepare_identity(
            &h.daemon.service.ctx,
            &catalog,
            cancel,
        )
        .await;
        drop(stop);
        assert!(outcome.is_err(), "the lookup ran and saw the cancellation");
        let eligible = h
            .read_only(
                "prepare_download_match_identity",
                json!({"trackId": "local:missing"}),
            )
            .await;
        assert_eq!(eligible.unwrap_err(), "NOT_FOUND");
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repair_soulseek_metadata_previews_repairs_and_is_manage_scoped() {
    let h = Harness::start().await;
    // A Soulseek row with no album: the repair looks at it.
    let row = Track {
        id: "slskd:peer:song".into(),
        provider: "slskd".into(),
        provider_id: "peer:song".into(),
        source_url: "slskd://peer/song".into(),
        title: "Song".into(),
        artist: "Someone".into(),
        ..Default::default()
    };
    h.store().save_track(&row).unwrap();
    assert_eq!(
        h.read_only("repair_soulseek_metadata", json!({}))
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    let dry = h
        .envelope(json!({"name":"repair_soulseek_metadata","arguments":{},"dryRun":true}))
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["planned"]["rowsInNextBatch"], 1, "{dry}");
    let report = h.full("repair_soulseek_metadata", json!({})).await.unwrap();
    assert_eq!(report["scannedCount"], 1, "{report}");
    assert_eq!(report["completed"], true);
    let after = h
        .envelope(json!({"name":"repair_soulseek_metadata","arguments":{},"dryRun":true}))
        .await
        .unwrap();
    assert_eq!(after["planned"]["finished"], true, "{after}");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn export_mp3_writes_a_copy_and_hides_host_paths() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("ffmpeg is not installed; skipping the MP3 export test");
        return;
    }
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let queued = h
        .full(
            "enqueue_download",
            json!({"trackId": track.id, "auto": true}),
        )
        .await
        .unwrap();
    h.wait_job(queued["job"]["id"].as_str().unwrap(), "completed")
        .await;
    let assets = h.store().list_assets().unwrap();
    assert_eq!(assets.len(), 1);
    let asset_id = assets[0].id.clone();

    assert_eq!(
        h.read_only("export_mp3", json!({"assetId": asset_id}))
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    assert_eq!(
        h.full("export_mp3", json!({"assetId": "missing"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    let dry = h
        .envelope(json!({"name":"export_mp3","arguments":{"assetId":asset_id},"dryRun":true}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["assetId"], asset_id);
    assert_eq!(
        h.store().list_assets().unwrap().len(),
        1,
        "a dry run writes nothing"
    );

    let exported = h
        .full("export_mp3", json!({"assetId": asset_id}))
        .await
        .unwrap();
    assert_ne!(exported["id"], asset_id);
    let all = h.store().list_assets().unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|a| a.path.ends_with(".mp3")));
    h.finish().await;
}

fn managed_fixture(path: &Path, track: Track) -> burrata_core::models::LocalAsset {
    serde_json::from_value(json!({
        "id":uuid::Uuid::new_v4().to_string(),"recordingId":track.id,"path":path,
        "hash":burrata_core::safe_copy::digest(path).unwrap(),"sourceCodec":"pcm_s16le",
        "finalCodec":"pcm_s16le","processing":"preserved","track":track
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_inventories_legacy_layouts_before_retry_on_two_boots() {
    // On disk before verified copies were introduced. Never use the current marker here.
    const LEGACY_MARKER: &str = "burrata.staged-verification.v1";
    let mut h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let mut files = Vec::new();
    for receipt in [false, true] {
        for verify in [false, true] {
            let id = uuid::Uuid::new_v4().to_string();
            let folder = if verify {
                format!("verification-{id}-old")
            } else {
                id.clone()
            };
            let stage = h.dir.path().join("music/.burrata-staging").join(&folder);
            std::fs::create_dir_all(&stage).unwrap();
            std::fs::write(
                stage.join(".burrata-verification-owner.json"),
                json!({"owner":LEGACY_MARKER,"jobId":id,"directory":folder}).to_string(),
            )
            .unwrap();
            let file = stage.join("source.flac");
            std::fs::write(&file, b"sole transfer").unwrap();
            if receipt {
                std::fs::write(stage.join("source.flac.receipt"), b"legacy").unwrap();
            }
            let job=serde_json::from_value(json!({"id":id,"state":"downloading","progress":90.0,
                "track":track,"createdAt":"","outputProfile":"source","candidate":burrata_core::models::Candidate::default()})).unwrap();
            h.store().save_job(&job).unwrap();
            files.push((id, file));
        }
    }
    for _ in 0..2 {
        h = h.restart().await;
        for (id, file) in &files {
            assert_eq!(std::fs::read(file).unwrap(), b"sole transfer");
            assert!(h
                .store()
                .get_job(id)
                .unwrap()
                .error
                .unwrap()
                .contains("legacy transfer"));
        }
        assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 0);
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_finishes_only_complete_chapter_sets_and_pairs_exports_with_preserved_sources() {
    let h = Harness::start().await;
    h.daemon.service.ctx.shutdown_workers().await;
    let settings = h.store().settings().unwrap();
    let mut expected = Vec::new();
    for (n, id) in ["partial", "whole", "export"].into_iter().enumerate() {
        let track = h.save_track(n as u32 + 1, id);
        let job=serde_json::from_value(json!({"id":id,"state":"validating","progress":92.0,
            "track":track,"createdAt":"","outputProfile":if id=="export"{"mp3"}else{"source"},
            "chapterIds":if id=="export"{vec![]}else{vec!["a","b"]},"candidate":burrata_core::models::Candidate::default()})).unwrap();
        h.store().save_job(&job).unwrap();
        let mut original = None::<String>;
        for (index, chapter) in ["a", "b"].into_iter().enumerate() {
            if id == "partial" && index == 1 {
                break;
            }
            let part = if id == "export" && index == 0 {
                id.to_owned()
            } else {
                format!("{id}-chapter-{index}")
            };
            let stage = h.dir.path().join("music/.burrata-staging").join(&part);
            std::fs::create_dir_all(&stage).unwrap();
            let audio = stage.join("tagged.wav");
            std::fs::write(&audio, wav(2, 220.0)).unwrap();
            let mut asset = managed_fixture(&audio, track.clone());
            if id != "export" {
                asset.track.provenance = json!({"chapter":{"jobId":id,"id":chapter}});
            } else if index == 0 {
                original = Some(asset.id.clone());
            } else {
                asset.track.provenance = json!({"derivedFromAssetId":original,"exportJobId":id});
                asset.final_codec = "mp3".into();
            }
            burrata_providers::media::journaled_publish(
                &audio, &settings, &part, &part, "wav", &mut asset, None,
            )
            .unwrap();
            if (id == "whole" && index == 0) || (id == "export" && index == 1) {
                expected.push((id, asset.path));
            }
        }
    }
    let mut h = h.restart().await;
    for boot in 0..2 {
        if boot > 0 {
            h = h.restart().await;
        }
        assert_ne!(h.store().get_job("partial").unwrap().state, "completed");
        assert!(h.store().download_import("partial").unwrap().is_none());
        for (id, path) in &expected {
            let job = h.store().get_job(id).unwrap();
            assert_eq!(job.state, "completed");
            assert_eq!(job.output_path.as_ref(), Some(path));
            assert_eq!(
                h.store().download_import(id).unwrap().unwrap()["source"],
                *path
            );
        }
        assert_eq!(h.store().list_assets().unwrap().len(), 5);
    }
    h.finish().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn daemon_replays_link_and_commit_boundaries_without_reimport() {
    for cut in 0..4 {
        let h = Harness::start().await;
        h.daemon.service.ctx.shutdown_workers().await;
        let track = h.save_track(1, "Track One");
        let settings = h.store().settings().unwrap();
        let stage = h.dir.path().join("music/.burrata-staging/late");
        std::fs::create_dir_all(&stage).unwrap();
        let audio = stage.join("tagged.wav");
        std::fs::write(&audio, wav(2, 220.0)).unwrap();
        let mut asset = managed_fixture(&audio, track.clone());
        let mut job:burrata_core::models::DownloadJob=serde_json::from_value(json!({"id":"late","state":"validating","progress":92.0,
            "track":track,"createdAt":"","outputProfile":"source","candidate":burrata_core::models::Candidate::default()})).unwrap();
        h.store().save_job(&job).unwrap();
        burrata_providers::media::journaled_publish(
            &audio,
            &settings,
            "late",
            "Published",
            "wav",
            &mut asset,
            None,
        )
        .unwrap();
        match cut {
            0 => std::fs::rename(&asset.path, &audio).unwrap(),
            1 => std::fs::hard_link(&asset.path, &audio).unwrap(),
            2 => (),
            _ => {
                job.state = "completed".into();
                job.output_path = Some(asset.path.clone());
                h.store().finish_download(&job, &asset).unwrap();
            }
        }
        let mut h = h.restart().await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !h.store().pending_download_imports().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let row = h.store().download_import("late").unwrap().unwrap();
        assert_eq!(row["done"], true);
        for boot in 0..2 {
            if boot > 0 {
                h = h.restart().await;
            }
            assert_eq!(h.store().download_import("late").unwrap().unwrap(), row);
            assert_eq!(h.store().get_job("late").unwrap().state, "completed");
            assert_eq!(
                h.store().get_asset_by_id(&asset.id).unwrap().unwrap().path,
                asset.path
            );
            assert_eq!(
                burrata_core::safe_copy::digest(Path::new(&asset.path)).unwrap(),
                asset.hash
            );
            assert!(!audio.exists() && !stage.join("publication.json").exists());
            assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 0);
        }
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn occupied_port_does_not_restore_pending_downloads() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let op = uuid::Uuid::new_v4().to_string();
    h.store().save_download_operation(&op,1,&json!({
        "id":op,"kind":"album","name":"Pending","createdAt":"2026-12-11","signature":"fixture",
        "params":{"outputProfile":"source","auto":true},"cancelled":false,
        "tracks":[{"track":track,"state":"matching"}]
    }).to_string()).unwrap();
    let mut live = h.save_track(2, "Live fixture");
    live.provenance = json!({"titleInference":{"type":"livePerformance"}});
    let path = h.dir.path().join("music/live.wav");
    std::fs::write(&path, wav(2, 440.0)).unwrap();
    let asset = managed_fixture(&path, live);
    h.store().save_asset(&asset).unwrap();
    let version = burrata_engine::autotag::VERSION;
    h.store().save_autotag_record(&asset.id,&asset.hash,version,"queued",&json!({
        "assetId":asset.id,"inputHash":asset.hash,"version":version,"status":"queued","attempts":0,
        "candidates":[],"updatedAt":"2026-12-11"
    })).unwrap();
    h.daemon.shutdown().await;
    let held = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = DaemonConfig::new(h.dir.path().join("data"));
    config.listen = held.local_addr().unwrap();
    config.start_playback = false;
    config.credentials = Some(h.keyring.clone());
    assert!(matches!(start(config.clone()).await,Err(e) if e.contains("cannot listen")));
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 0);
    {
        let store = burrata_store::storage::Store::open(
            &h.dir.path().join("data/burrata.sqlite"),
            Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        assert_eq!(
            store
                .get_autotag_record(&asset.id, &asset.hash, version)
                .unwrap()
                .unwrap()["status"],
            "queued"
        );
        assert_eq!(burrata_core::safe_copy::digest(&path).unwrap(), asset.hash);
    }
    // Keep the conflict in place. Releasing and rebinding the same port races other tests.
    config.listen.set_port(0);
    let daemon = start(config).await.unwrap();
    assert_ne!(daemon.addr, held.local_addr().unwrap());
    tokio::time::timeout(Duration::from_secs(20), async {
        while h.slskd.enqueued.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while daemon
            .service
            .ctx
            .store
            .get_autotag_record(&asset.id, &asset.hash, version)
            .unwrap()
            .unwrap()["status"]
            != "review"
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    daemon.shutdown().await;
    assert_eq!(h.slskd.enqueued.load(Ordering::SeqCst), 1);
    h.server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn publication_after_monitor_exit_is_delivered_once_across_restarts() {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    h.daemon.service.ctx.shutdown_workers().await;
    let src = h.dir.path().join("music/final.wav");
    std::fs::write(&src, b"audio").unwrap();
    let extras = h.dir.path().join("extras");
    let mut settings = burrata_service::connectors::ConnectorSettings::default();
    settings.extras_folder = extras.to_string_lossy().into_owned();
    burrata_service::connectors::save_settings(h.store(), &settings).unwrap();
    let job=serde_json::from_value(json!({
        "id":"late","state":"completed","progress":100.0,"outputPath":src,"track":track,
        "createdAt":"2026-12-11","outputProfile":"source","candidate":burrata_core::models::Candidate::default()
    })).unwrap();
    h.store().save_job(&job).unwrap();
    assert_eq!(h.store().pending_download_imports().unwrap(), ["late"]);
    let h = h.restart().await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !h.store().pending_download_imports().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read(extras.join("final.wav")).unwrap(), b"audio");
    let completed = h.store().download_import("late").unwrap().unwrap();
    assert!(completed["attempt"].is_string());
    let h = h.restart().await;
    assert_eq!(
        h.store().download_import("late").unwrap().unwrap(),
        completed
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_with_held_sibling_survives_history_pressure_and_shutdown() {
    use burrata_service::download_ops::{NewOperation, OperationParams, OperationTrack};
    let h = Harness::start().await;
    let tracks = h.album();
    h.slskd.mode.store(HOLD, Ordering::SeqCst);
    let started = h
        .full(
            "download_album",
            json!({"trackIds":[tracks[0].id,tracks[1].id]}),
        )
        .await
        .unwrap();
    let op = op_id(&started);
    let status = h.wait_operation(&op, &["downloading"]).await;
    let id = status["tracks"][0]["jobId"].as_str().unwrap();
    let ctx = &h.daemon.service.ctx;
    ctx.acquisition.cancel(id).await.unwrap();
    h.wait_job(id, "cancelled").await;
    h.full("retry_download_operation", json!({"operationId":op}))
        .await
        .unwrap();
    h.wait_operation(&op, &["downloading"]).await;
    for i in 0..51 {
        let (history_id, _) = ctx
            .downloads
            .start(
                ctx,
                NewOperation {
                    id: None,
                    kind: "playlist",
                    name: "history".into(),
                    signature: format!("history-{i}"),
                    params: OperationParams {
                        output_profile: "source".into(),
                        playlist_context: None,
                        source_provider: None,
                        auto: false,
                    },
                    tracks: vec![OperationTrack {
                        track: tracks[2].clone(),
                        pick: None,
                    }],
                },
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while ctx.downloads.status(ctx, &history_id).unwrap()["state"] == "matching" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    assert!(ctx.downloads.status(ctx, &op).is_ok());
    tokio::time::timeout(Duration::from_secs(15), h.finish())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_downloads_list_filters_by_status_and_clears_unavailable_records_without_touching_files(
) {
    let h = Harness::start().await;
    let track = h.save_track(1, "Track One");
    let present = h.dir.path().join("present.flac");
    std::fs::write(&present, b"audio").unwrap();
    let gone = h.dir.path().join("gone.flac");
    for (id, state, output) in [
        ("failed", "failed", None),
        ("cancelled", "cancelled", None),
        ("present", "completed", Some(present.clone())),
        ("gone", "completed", Some(gone.clone())),
        ("running", "downloading", None),
    ] {
        let job = serde_json::from_value(json!({
            "id": id, "state": state, "progress": 10.0, "outputPath": output, "track": track,
            "createdAt": "2026-12-13T00:00:00Z", "outputProfile": "source",
            "candidate": burrata_core::models::Candidate::default()
        }))
        .unwrap();
        h.store().save_job(&job).unwrap();
    }
    let ids = |value: Value| -> Vec<String> {
        let mut ids: Vec<String> = value["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|job| job["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    };
    for (status, expected) in [
        ("failed", vec!["failed"]),
        ("completed", vec!["present"]),
        ("missing", vec!["gone"]),
        ("downloading", vec!["running"]),
    ] {
        let page = h
            .read_only("download_jobs", json!({"status": status}))
            .await
            .unwrap();
        assert_eq!(ids(page.clone()), expected, "{status}");
        assert_eq!(page["total"], expected.len());
    }
    assert_eq!(
        h.read_only("download_jobs", json!({"status": "bogus"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    let all = h.read_only("download_jobs", json!({})).await.unwrap();
    assert_eq!(all["total"], 5);
    // The other filters apply to every download before paging; the facets list all choices.
    let one = h
        .read_only(
            "download_jobs",
            json!({"limit": 1, "artist": track.artist.clone(), "query": "track one", "since": "2026-12-01T00:00:00Z"}),
        )
        .await
        .unwrap();
    assert_eq!(
        (one["total"].clone(), one["items"].as_array().unwrap().len()),
        (json!(5), 1)
    );
    assert_eq!(
        h.read_only("download_jobs", json!({"since": "2027-01-01T00:00:00Z"}))
            .await
            .unwrap()["total"],
        0
    );
    assert_eq!(
        h.read_only("download_jobs", json!({"artist": "Nobody"}))
            .await
            .unwrap()["total"],
        0
    );
    assert_eq!(all["facets"]["artists"], json!([track.artist.clone()]));

    let plan = h
        .full("remove_unavailable_downloads", json!({"dryRun": true}))
        .await
        .unwrap();
    assert_eq!(plan["planned"]["removed"], 3);
    assert_eq!(
        h.store().list_jobs().unwrap().len(),
        5,
        "a dry run removes nothing"
    );
    let done = h
        .full("remove_unavailable_downloads", json!({}))
        .await
        .unwrap();
    assert_eq!(done["removed"], 3);
    let left: Vec<String> = h
        .store()
        .list_jobs()
        .unwrap()
        .into_iter()
        .map(|job| job.id)
        .collect();
    assert_eq!(left.len(), 2);
    assert!(left.contains(&"present".to_owned()) && left.contains(&"running".to_owned()));
    assert!(present.is_file(), "files are never deleted");
    h.finish().await;
}

/// A guest may download on the server only songs it was shared, by id, a few at a time, and
/// learns only that the download started.
#[tokio::test(flavor = "multi_thread")]
async fn a_guests_server_download_is_limited_to_shared_songs_and_two_at_a_time() {
    use burrata_daemon::guest_access::{GuestLibraryAccess, GuestPermissions};
    let h = Harness::start().await;
    let tracks = h.album();
    h.slskd.mode.store(HOLD, Ordering::SeqCst);
    let private = Track {
        id: "local:private".into(),
        provider: "local".into(),
        provider_id: "private".into(),
        title: "Private".into(),
        artist: "Fixture Artist".into(),
        ..Default::default()
    };
    h.store()
        .cache_missing_tracks(std::slice::from_ref(&private))
        .unwrap();
    let (_, token) = h
        .daemon
        .devices
        .create_guest(
            "guest-downloads",
            burrata_daemon::tokens::Tier::Read,
            None,
            Some(GuestPermissions {
                download_on_server: true,
                library_access: Some(GuestLibraryAccess {
                    saved_library: true,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        )
        .unwrap();
    let ask = |arguments: Value| {
        h.call_with(
            &token,
            json!({"name":"download_on_server","arguments":arguments}),
        )
    };
    let one = |id: &str| json!({"kind":"track","trackId":id});

    let private = ask(one("local:private")).await.unwrap_err();
    let unknown = ask(one("local:unknown")).await.unwrap_err();
    assert_eq!(private, "NOT_FOUND");
    assert_eq!(
        private, unknown,
        "a private song answers like an unknown one"
    );

    let many = vec![tracks[0].id.clone(); 101];
    let refused = ask(json!({"kind":"playlist","name":"Many","trackIds":many,"dryRun":true}))
        .await
        .unwrap_err();
    assert_eq!(refused, "INVALID_ARGUMENT");

    // A playlist id would name the host's rows.
    assert_eq!(
        ask(json!({"kind":"playlist","playlistId":"any","dryRun":true}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );

    // Rows would be downloaded instead of the ids that were checked.
    for extra in [json!({}), json!({"trackId": tracks[0].id})] {
        let mut arguments = json!({"kind":"track","dryRun":true,
            "tracks":[{"artist":"Anyone","title":"Anything at all"}]});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        assert_eq!(ask(arguments).await.unwrap_err(), "INVALID_ARGUMENT");
    }

    // A plan tells nothing of the host's folder, sources or titles.
    let plan = ask(json!({"kind":"track","trackId":tracks[0].id,"dryRun":true})).await;
    assert_eq!(plan.unwrap(), json!({"dryRun": true}));

    let mut listed = Vec::new();
    for track in &tracks[..2] {
        let started = ask(one(&track.id)).await.unwrap();
        listed.push(op_id(&started));
        let extra: Vec<&String> = started
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| !["operationId", "state", "counts", "reused"].contains(&key.as_str()))
            .collect();
        assert!(extra.is_empty(), "{started}");
    }
    assert_eq!(ask(one(&tracks[2].id)).await.unwrap_err(), "BUSY");
    // The limit is the guest's own: the host can still start one.
    h.full("download_on_server", one(&tracks[2].id))
        .await
        .unwrap();

    // Cancelled downloads free the guest to start again; ones waiting for a source do not.
    let mut settings = h.store().settings().unwrap();
    settings.soulseek_wait_for_source = true;
    h.store().save_settings(&settings).unwrap();
    let missing = [
        h.save_track(8, "Absent Melody"),
        h.save_track(9, "Unheard Refrain"),
    ];
    for id in &listed {
        h.full("cancel_download_operation", json!({"operationId": id}))
            .await
            .unwrap();
        h.wait_operation(id, &["cancelled"]).await;
    }
    // A public song is planned from the guest listing, not from the host's saved row.
    let public = Track {
        id: "deezer:4242".into(),
        provider: "deezer".into(),
        provider_id: "4242".into(),
        source_url: "https://www.deezer.com/track/4242".into(),
        title: "Public Provider Title".into(),
        local_path: None,
        asset_id: None,
        favorite: false,
        ..tracks[0].clone()
    };
    h.store().cache_guest_lookup(&public).unwrap();
    h.store()
        .save_track(&Track {
            title: "Private host edit".into(),
            ..public.clone()
        })
        .unwrap();
    let started = ask(one(&public.id)).await.unwrap();
    let id = op_id(&started);
    let status = h
        .full("get_download_operation", json!({"operationId": id}))
        .await
        .unwrap()
        .to_string();
    assert!(status.contains("Public Provider Title"), "{status}");
    assert!(!status.contains("Private host edit"), "{status}");
    h.full("cancel_download_operation", json!({"operationId": id}))
        .await
        .unwrap();
    h.wait_operation(&id, &["cancelled", "partial", "completed"])
        .await;
    // A song the host has no row of at all downloads too.
    let unseen = Track {
        id: "deezer:4343".into(),
        provider_id: "4343".into(),
        source_url: "https://www.deezer.com/track/4343".into(),
        title: "Never Seen By The Host".into(),
        ..public.clone()
    };
    h.store().cache_guest_lookup(&unseen).unwrap();
    assert!(h.store().get_track(&unseen.id).unwrap().is_none());
    let started = ask(one(&unseen.id)).await.unwrap();
    h.full(
        "cancel_download_operation",
        json!({"operationId": op_id(&started)}),
    )
    .await
    .unwrap();
    for track in &missing {
        let started = ask(one(&track.id)).await.unwrap();
        h.wait_operation(&op_id(&started), &["partial"]).await;
    }
    assert_eq!(ask(one(&tracks[2].id)).await.unwrap_err(), "BUSY");
    h.finish().await;
}
