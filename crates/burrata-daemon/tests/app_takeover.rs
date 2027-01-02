//! The player taking over the app's library: the saved queue, a staged factory reset and a
//! restore cut short. Made-up data only; credentials stay in memory.
use burrata_daemon::{start, DaemonConfig, RunningDaemon};
use burrata_engine::{playback_history::PlaybackHistory, profile_lock};
use burrata_service::discovery::read_window;
use burrata_store::{hooks::NoopStoreHooks, storage::Store};
use reqwest::Client;
use serde_json::{json, Value};
use std::{fs, path::Path, sync::Arc};

fn config(dir: &Path, own_window: bool) -> DaemonConfig {
    let mut config = DaemonConfig::new(dir.to_path_buf());
    config.use_memory_credentials();
    burrata_engine::native_output::use_null_output_for_tests();
    config.start_playback = true;
    config.window_access = own_window;
    config
}

async fn running(dir: &Path, own_window: bool) -> RunningDaemon {
    start(config(dir, own_window)).await.unwrap()
}

fn library(dir: &Path) -> Store {
    Store::open(&dir.join("burrata.sqlite"), Arc::new(NoopStoreHooks)).unwrap()
}

fn collections(dir: &Path) -> Vec<String> {
    library(dir)
        .list_collections()
        .unwrap()
        .into_iter()
        .map(|collection| collection.name)
        .collect()
}

/// An app library of this version with one collection.
fn app_library(dir: &Path, collection: &str) {
    let store = library(dir);
    // The app's version, not this crate's.
    let version = burrata_daemon::version::server_info().app_version;
    profile_lock::record_app(&store, &version).unwrap();
    store
        .save_playback_checkpoint_and_engine(None, None, Some(&json!("native")))
        .unwrap();
    store.create_collection(collection).unwrap();
}

async fn window_call(dir: &Path, name: &str, arguments: Value) -> Value {
    let (url, value) = read_window(dir).expect("the window's value");
    let reply: Value = Client::new()
        .post(format!("{url}/v1/window/call"))
        .bearer_auth(value.expose())
        .json(&json!({"name": name, "arguments": arguments}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reply["isError"], false, "{name}: {reply}");
    reply["structuredContent"]["result"].clone()
}

/// One queue entry with every field 0.1.67 writes (its `Track`, serialized): the unset ones
/// are `null`, and only `playbackRange` and `dateAdded` are left out.
fn track(id: &str, title: &str) -> Value {
    json!({
        "id": id, "provider": "youtube", "providerId": id,
        "sourceUrl": format!("https://www.youtube.com/watch?v={id}"),
        "artist": "Made Up", "title": title, "version": null, "album": null,
        "albumArtist": null, "recordingDate": null, "trackNumber": null, "trackTotal": null,
        "discNumber": null, "discTotal": null, "remixers": null, "label": null,
        "genre": null, "normalizedGenre": null, "durationSeconds": 200.0, "bpm": null,
        "key": null, "releaseDate": null, "artworkUrl": null, "isrc": null,
        "catalogNumber": null, "rank": null, "previewUrl": null, "favorite": false,
        "disposition": null, "localPath": null, "localAvailability": "none",
        "assetId": null, "provenance": null,
    })
}

/// The queue and session exactly as 0.1.67 and 0.1.68 wrote them
/// (`persist_playback_state`), in a library they did not mark as theirs.
fn old_queue() -> (Value, Value) {
    let tracks = [track("aaaaaaaaaaa", "One"), track("bbbbbbbbbbb", "Two")];
    (
        json!({"tracks": [tracks[0], tracks[1], tracks[0]],
               "entryIds": ["e1", "e2", "e3"], "queueRevision": 7,
               "queueLoudnessContexts": {}}),
        json!({"index": 1, "currentEntryId": "e2", "queueRevision": 7, "position": 23.5,
               "volume": 0.3, "repeat": "all", "shuffle": true, "finished": false}),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_saved_queue_of_0_1_67_comes_up_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (queue, session) = old_queue();
    library(dir.path())
        .save_playback_checkpoint_and_engine(Some(&queue), Some(&session), Some(&json!("native")))
        .unwrap();

    let player = running(dir.path(), true).await;
    let seen = window_call(dir.path(), "get_playback_snapshot", json!({})).await;
    let ids: Vec<&str> = seen["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["aaaaaaaaaaa", "bbbbbbbbbbb", "aaaaaaaaaaa"]);
    assert_eq!(seen["queueEntryIds"], json!(["e1", "e2", "e3"]));
    assert_eq!(seen["currentIndex"], 1);
    assert_eq!(seen["position"], 23.5);
    assert_eq!(seen["volume"], 0.3);
    assert_eq!(seen["repeat"], "all");
    assert_eq!(seen["shuffle"], true);
    player.shutdown().await;

    let again = running(dir.path(), true).await;
    let later = window_call(dir.path(), "get_playback_snapshot", json!({})).await;
    for key in [
        "queueEntryIds",
        "currentIndex",
        "position",
        "volume",
        "repeat",
        "shuffle",
    ] {
        assert_eq!(later[key], seen[key], "{key}");
    }
    again.shutdown().await;
}

/// A queue still in the window's browser storage is not declared moved by anyone but the
/// window's own move.
#[tokio::test(flavor = "multi_thread")]
async fn an_unmoved_queue_waits_for_the_window_and_is_taken_over_once() {
    let dir = tempfile::tempdir().unwrap();
    library(dir.path()).create_collection("Mine").unwrap();
    let player = running(dir.path(), true).await;
    let asked = window_call(dir.path(), "migrate_native_playback", json!({})).await;
    assert_eq!(asked["migrationRequired"], true, "{asked}");
    // Nothing can start a queue of its own before the old one has moved.
    let (url, value) = read_window(dir.path()).unwrap();
    let refused: Value = Client::new()
        .post(format!("{url}/v1/window/call"))
        .bearer_auth(value.expose())
        .json(&json!({"name": "playback_command",
                      "arguments": {"command": {"action": "volume", "volume": 0.9}}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("migration is pending"),
        "{refused}"
    );
    player.shutdown().await;
    assert_eq!(
        library(dir.path())
            .get_json_preference("playbackEngine.v1")
            .unwrap(),
        None
    );

    let player = running(dir.path(), true).await;
    let (queue, session) = old_queue();
    let mut legacy = session;
    legacy["tracks"] = queue["tracks"].clone();
    legacy["entryIds"] = queue["entryIds"].clone();
    legacy["queueRevision"] = json!(0);
    let moved = window_call(
        dir.path(),
        "migrate_native_playback",
        json!({"legacy": legacy}),
    )
    .await;
    assert_eq!(moved["currentIndex"], 1, "{moved}");
    assert_eq!(moved["position"], 23.5);
    assert_eq!(moved["volume"], 0.3);
    assert_eq!(moved["repeat"], "all");
    assert_eq!(moved["shuffle"], true);
    // A second, different old queue changes nothing.
    let again = window_call(
        dir.path(),
        "migrate_native_playback",
        json!({"legacy": {"tracks": [], "entryIds": [], "index": -1}}),
    )
    .await;
    assert_eq!(again["queueEntryIds"], json!(["e1", "e2", "e3"]), "{again}");
    player.shutdown().await;
}

/// Without being the window's own player, the same library is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn another_program_does_not_open_an_unmarked_library() {
    let dir = tempfile::tempdir().unwrap();
    library(dir.path()).create_collection("Mine").unwrap();
    assert!(start(config(dir.path(), false)).await.is_err());
    assert_eq!(collections(dir.path()), ["Mine"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_staged_reset_is_carried_out_exactly_once_by_whoever_starts_first() {
    for first_is_the_window_player in [true, false] {
        // Staged, and cut short after the files were moved aside.
        for already_moved in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            app_library(dir.path(), "Before");
            burrata_engine::factory_reset::stage(dir.path(), &[]).unwrap();
            if already_moved {
                burrata_engine::factory_reset::prepare_startup(dir.path(), false).unwrap();
            }

            let first = running(dir.path(), first_is_the_window_player).await;
            first.shutdown().await;
            assert!(collections(dir.path()).is_empty());
            assert!(!burrata_engine::factory_reset::pending(dir.path()).unwrap());
            library(dir.path()).create_collection("After").unwrap();

            for own_window in [false, true] {
                let next = running(dir.path(), own_window).await;
                next.shutdown().await;
                assert_eq!(collections(dir.path()), ["After"]);
            }
        }
    }
}

/// A restore of the app cut short while it swapped the databases: whoever comes next puts the
/// old library back whole.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_cut_short_is_rolled_back_by_the_player() {
    for own_window in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        // Made without a player: one run in this process may still hold the files, and
        // Windows then refuses to move them.
        app_library(dir.path(), "Old");
        drop(PlaybackHistory::open(&dir.path().join("playback-history.sqlite")).unwrap());

        let data = fs::canonicalize(dir.path()).unwrap();
        let id = "5b1c8c1e-52d0-4c7e-9a53-2f4a3f0b9a11";
        let recovery = data.join(".backup-restore-recovery").join(id);
        let stage = data.join(".backup-restore-stage").join(id);
        fs::create_dir_all(&recovery).unwrap();
        fs::create_dir_all(&stage).unwrap();
        for database in ["burrata.sqlite", "playback-history.sqlite"] {
            for suffix in ["", "-wal", "-shm"] {
                let name = format!("{database}{suffix}");
                if data.join(&name).is_file() {
                    fs::copy(data.join(&name), recovery.join(&name)).unwrap();
                    fs::remove_file(data.join(&name)).unwrap();
                }
            }
        }
        // The backup made before every restore; its presence is required.
        fs::create_dir_all(data.join("backup-recovery")).unwrap();
        fs::write(
            data.join("backup-recovery")
                .join(format!("pre-restore-{id}.burrata-backup")),
            b"made up",
        )
        .unwrap();
        let journal = json!({
            "transactionId": id, "snapshotId": id,
            "stageDirectory": stage, "recoveryDirectory": recovery,
            "recoveryArchive": data.join("backup-recovery").join(format!("pre-restore-{id}.burrata-backup")),
            "mode": "replace", "phase": "swapping", "hadLibrary": true, "hadHistory": true,
        });
        fs::write(
            data.join(".burrata-pending-restore.json"),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();

        let player = running(&data, own_window).await;
        player.shutdown().await;
        assert_eq!(collections(&data), ["Old"]);
        assert!(!data.join(".burrata-pending-restore.json").exists());
    }
}
