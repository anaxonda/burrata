//! Deleting a file that was also exported (Android) checks both copies. The
//! exporter and the folder host are process-wide, hence a test binary of its own.
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use burrata_service::{saf_library, storage_export};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// The probe fails while deleting would still work.
static UNREADABLE: AtomicBool = AtomicBool::new(false);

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
        if UNREADABLE.load(Ordering::SeqCst) {
            return Err("SecurityException: no access".into());
        }
        std::fs::File::open(locator).map_err(|e| format!("FileNotFoundException: {e}"))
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
    UNREADABLE.store(true, Ordering::SeqCst);
    assert!(call(&daemon, &args, true).await.is_err());
    assert!(call(&daemon, &earlier, false).await.is_err());
    assert!(file.exists() && document.exists());

    // Readable again and unchanged: both go.
    UNREADABLE.store(false, Ordering::SeqCst);
    let ready = confirmed(call(&daemon, &args, true).await.unwrap());
    call(&daemon, &ready, false).await.unwrap();
    assert!(!file.exists() && !document.exists());
    daemon.shutdown().await;
}
