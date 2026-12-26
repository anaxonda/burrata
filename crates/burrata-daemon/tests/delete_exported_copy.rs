//! Deleting a file that was also exported (Android) checks both copies. The
//! exporter and the folder host are process-wide, hence a test binary of its own.
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use burrata_service::{saf_library, storage_export};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
};

/// What opening a document answers, as the Android host words it. Deleting
/// works whatever this says.
static FAULT: AtomicU8 = AtomicU8::new(0);
const FAULTS: [&str; 3] = [
    "NoDescriptor: the provider gave no file",
    "AccessLost: no permission for this document",
    "Unreadable: the provider is away",
];

/// Locators are plain paths.
struct Documents;
impl saf_library::SafLibraryHost for Documents {
    fn folders(&self) -> Result<Vec<saf_library::SafFolder>, String> {
        Ok(Vec::new())
    }
    fn scan(&self, _: &str) -> Result<Vec<saf_library::SafAudio>, String> {
        Ok(Vec::new())
    }
    fn remove(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn delete(&self, locator: &str) -> Result<(), String> {
        std::fs::remove_file(locator).map_err(|e| e.to_string())
    }
    fn open(&self, locator: &str) -> Result<std::fs::File, String> {
        match FAULT.load(Ordering::SeqCst) {
            0 => std::fs::File::open(locator).map_err(|e| format!("DocumentMissing: {e}")),
            fault => Err(FAULTS[usize::from(fault) - 1].into()),
        }
    }
}

struct Copies;
impl storage_export::StorageExporter for Copies {
    fn handles(&self, kind: &str) -> bool {
        kind == "saf"
    }
    fn export(
        &self,
        _: &Path,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<storage_export::Exported, String> {
        Err("unused".into())
    }
    fn delete(&self, _: &str, _: &str, locator: &str) -> Result<(), String> {
        std::fs::remove_file(locator).map_err(|e| e.to_string())
    }
}

async fn call(daemon: &RunningDaemon, arguments: &Value, dry: bool) -> Result<Value, String> {
    let body: Value = reqwest::Client::new()
        .post(format!("http://{}/v1/call", daemon.addr))
        .bearer_auth(&daemon.tokens.full)
        .json(&json!({"name":"delete_track_file","arguments":arguments,"dryRun":dry}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    if body["isError"] == json!(true) {
        Err(body["structuredContent"]["error"].to_string())
    } else {
        Ok(body["structuredContent"]["result"].clone())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exported_copy_is_checked_before_either_file_is_deleted() {
    saf_library::set_host(Arc::new(Documents));
    storage_export::set_host_exporter(Arc::new(Copies));
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let store = daemon.service.ctx.store.clone();
    store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    let file = dir.path().join("song.flac");
    let document = dir.path().join("exported.flac");
    std::fs::write(&file, b"library copy").unwrap();
    std::fs::write(&document, b"library copy").unwrap();
    let track = Track {
        id: "catalog:song".into(),
        provider: "catalog".into(),
        provider_id: "song".into(),
        artist: "Fixture Artist".into(),
        title: "song".into(),
        provenance: json!({"publicationJobId":"song"}),
        ..Track::default()
    };
    let asset: LocalAsset = serde_json::from_value(json!({
        "id":"song", "recordingId":track.id, "path":file,
        "hash":burrata_core::file_identity::hash_file(&file).unwrap(),
        "sourceCodec":"flac", "finalCodec":"flac", "processing":"fixture", "track":track,
    }))
    .unwrap();
    store.save_asset(&asset).unwrap();
    store
        .set_asset_locator(&burrata_store::storage::locators::AssetLocator {
            asset_id: "song".into(),
            kind: "saf".into(),
            locator: document.to_string_lossy().into_owned(),
            label: "Music/song.flac".into(),
        })
        .unwrap();
    let args = json!({"trackId":"catalog:song","assetId":"song"});
    let confirmed = |dry: Value| {
        let mut confirmed = args.clone();
        confirmed["confirmationToken"] = dry["planned"]["confirmationToken"].clone();
        confirmed
    };

    // Only the exported document changes after the preview.
    let stale = confirmed(call(&daemon, &args, true).await.unwrap());
    std::fs::write(&document, b"another recording altogether").unwrap();
    assert!(call(&daemon, &stale, false).await.is_err());
    assert!(file.exists() && document.exists());

    // It cannot be read, though it could be deleted.
    let earlier = confirmed(call(&daemon, &args, true).await.unwrap());
    for fault in 1..=3 {
        FAULT.store(fault, Ordering::SeqCst);
        assert!(call(&daemon, &args, true).await.is_err());
        assert!(call(&daemon, &earlier, false).await.is_err());
        assert!(file.exists() && document.exists());
        assert!(store.get_asset_by_id("song").unwrap().is_some());
    }

    // The document really is gone: the library copy and record can go.
    FAULT.store(0, Ordering::SeqCst);
    std::fs::remove_file(&document).unwrap();
    let ready = confirmed(call(&daemon, &args, true).await.unwrap());
    call(&daemon, &ready, false).await.unwrap();
    assert!(!file.exists());
    assert!(store.get_asset_by_id("song").unwrap().is_none());
    daemon.shutdown().await;
}
