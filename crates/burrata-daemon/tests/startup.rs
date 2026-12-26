//! What the daemon takes up again when it starts: file work a crash interrupted and the
//! playback diagnostics switch. Real files in a temporary folder, no network.
use burrata_core::{
    download_organize::{DownloadMoveRequest, OrganizeEntry},
    models::LocalAsset,
};
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use burrata_providers::playback_diagnostics;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

mod support;

/// The diagnostics recorder is one per process and every start sets it.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn daemon(dir: &Path) -> RunningDaemon {
    let mut config = DaemonConfig::new(dir.join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    start(config).await.unwrap()
}

fn asset(daemon: &RunningDaemon, id: &str) -> LocalAsset {
    let store = &daemon.service.ctx.store;
    store.get_asset_by_id(id).unwrap().unwrap()
}

fn staging(dir: &Path, name: &str) -> PathBuf {
    let path = std::fs::canonicalize(dir.join("music"))
        .unwrap()
        .join(".burrata-staging")
        .join(name);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// A move stopped after the new link was made: the library still names the old path.
fn interrupted_move(dir: &Path, asset: &LocalAsset) -> (PathBuf, PathBuf) {
    let stage = staging(dir, "download-moves").join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&stage).unwrap();
    let target = Path::new(&asset.path).with_file_name("Moved.wav");
    std::fs::hard_link(&asset.path, stage.join("audio")).unwrap();
    std::fs::hard_link(&asset.path, &target).unwrap();
    let journal = json!({
        "request": {"assetId": asset.id, "sourcePath": asset.path, "destinationPath": target},
        "hash": asset.hash,
    });
    std::fs::write(stage.join("move.json"), journal.to_string()).unwrap();
    (target, stage)
}

/// An organize move stopped after its copy was published, before the library was updated.
fn interrupted_organize(dir: &Path, asset: &LocalAsset) -> (PathBuf, PathBuf) {
    let id = uuid::Uuid::new_v4();
    let stage = staging(dir, "organize-moves").join(id.to_string());
    std::fs::create_dir_all(&stage).unwrap();
    let source = PathBuf::from(&asset.path);
    let target = source.with_file_name("Organized.wav");
    let proof = |kind: &str| source.with_file_name(format!(".burrata-organize-{id}.{kind}"));
    std::fs::hard_link(&source, proof("source")).unwrap();
    std::fs::copy(&source, &target).unwrap();
    std::fs::hard_link(&target, proof("proof")).unwrap();
    let entry = OrganizeEntry {
        batch_id: uuid::Uuid::new_v4(),
        root: source.parent().unwrap().to_string_lossy().into_owned(),
        request: DownloadMoveRequest {
            asset_id: asset.id.clone(),
            source_path: asset.path.clone(),
            destination_path: target.to_string_lossy().into_owned(),
        },
        undo: false,
        hash: asset.hash.clone(),
    };
    let entry = serde_json::to_vec(&entry).unwrap();
    std::fs::write(stage.join("organize.json"), entry).unwrap();
    (target, stage)
}

/// A tag write stopped before the tagged copy replaced the file. Returns the new hash and journal.
fn interrupted_retag(dir: &Path, asset: &LocalAsset) -> (String, PathBuf) {
    let temporary = Path::new(&asset.path).with_file_name(".burrata-retag-fixture.wav");
    let mut bytes = std::fs::read(&asset.path).unwrap();
    bytes.extend(b"tagged");
    std::fs::write(&temporary, &bytes).unwrap();
    let mut tagged = asset.clone();
    tagged.hash = format!("{:x}", Sha256::digest(&bytes));
    let id = uuid::Uuid::new_v4().to_string();
    tagged.track.provenance["retagJournalId"] = json!(id);
    let journal = staging(dir, "analysis").join(format!("{id}.json"));
    let body = json!({
        "id": id, "previous_hash": asset.hash, "temporary_path": temporary, "asset": tagged,
    });
    std::fs::write(&journal, body.to_string()).unwrap();
    (tagged.hash, journal)
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_file_work_is_finished_before_the_daemon_serves() {
    let _one = ONE_AT_A_TIME.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let first = daemon(dir.path()).await;
    let moved = support::register_download(&first, dir.path(), "move", "A", "Move");
    let organized = support::register_download(&first, dir.path(), "organize", "B", "Organize");
    let retagged = support::register_download(&first, dir.path(), "retag", "C", "Retag");
    first.shutdown().await;
    let (move_target, move_stage) = interrupted_move(dir.path(), &moved);
    let (organize_target, organize_stage) = interrupted_organize(dir.path(), &organized);
    let (hash, journal) = interrupted_retag(dir.path(), &retagged);

    // Read right after the start: nothing here waits for a background task.
    let second = daemon(dir.path()).await;
    for (before, target, stage) in [
        (&moved, move_target, move_stage),
        (&organized, organize_target, organize_stage),
    ] {
        assert_eq!(asset(&second, &before.id).path, target.to_string_lossy());
        assert!(target.is_file() && !Path::new(&before.path).exists());
        assert!(!stage.exists(), "the journal is done with");
    }
    let after = asset(&second, &retagged.id);
    assert_eq!(after.hash, hash);
    let bytes = std::fs::read(&after.path).unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(bytes)), hash);
    assert!(!journal.exists());
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovery_that_fails_neither_stops_the_start_nor_touches_the_files() {
    let _one = ONE_AT_A_TIME.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let first = daemon(dir.path()).await;
    let kept = support::register_download(&first, dir.path(), "kept", "A", "Kept");
    first.shutdown().await;
    let mut journals = vec![staging(dir.path(), "analysis").join("broken.json")];
    let id = uuid::Uuid::new_v4().to_string();
    for (folder, file) in [
        (format!("download-moves/{id}"), "move.json"),
        (format!("organize-moves/{id}"), "organize.json"),
        ("job-broken".to_owned(), "publication.json"),
    ] {
        journals.push(staging(dir.path(), &folder).join(file));
    }
    for journal in &journals {
        std::fs::write(journal, "not a journal").unwrap();
    }

    let second = daemon(dir.path()).await;
    let answer = reqwest::Client::new()
        .post(format!("http://{}/v1/call", second.addr))
        .bearer_auth(&second.tokens.full)
        .json(&json!({"name": "get_app_status", "arguments": {}}))
        .send()
        .await
        .unwrap();
    assert!(answer.status().is_success(), "{}", answer.status());
    let after = asset(&second, &kept.id);
    assert_eq!((&after.path, &after.hash), (&kept.path, &kept.hash));
    assert!(Path::new(&kept.path).is_file());
    for journal in &journals {
        assert!(journal.is_file(), "kept for review: {}", journal.display());
    }
    second.shutdown().await;

    // The music folder is on a disk that is not there now.
    std::fs::rename(dir.path().join("music"), dir.path().join("unplugged")).unwrap();
    let third = daemon(dir.path()).await;
    assert_eq!(asset(&third, &kept.id).path, kept.path);
    assert!(!dir.path().join("music").exists(), "nothing is made there");
    third.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn playback_diagnostics_left_on_record_again_after_a_restart() {
    let _one = ONE_AT_A_TIME.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let first = daemon(dir.path()).await;
    assert!(!playback_diagnostics::is_enabled());
    let store = &first.service.ctx.store;
    burrata_service::shared::set_playback_diagnostics_enabled(store, true).unwrap();
    first.shutdown().await;
    // A new process starts with the recorder off.
    playback_diagnostics::set_enabled(false);
    let second = daemon(dir.path()).await;
    assert!(playback_diagnostics::is_enabled());
    second.shutdown().await;
    playback_diagnostics::set_enabled(false);
}
