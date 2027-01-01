use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// SQLite virtual-machine steps, in thousands, that `work` costs on every
/// connection of the store: rows looked at, without timing noise.
fn steps(store: &Store, work: impl FnOnce()) -> u64 {
    let count = Arc::new(AtomicU64::new(0));
    let watch = |handler: Option<Arc<AtomicU64>>| {
        let connections = std::iter::once(&store.connection).chain(store.read_connections.iter());
        for connection in connections {
            let connection = connection.lock().unwrap();
            match handler.clone() {
                Some(count) => connection.progress_handler(
                    100,
                    Some(move || {
                        count.fetch_add(1, Ordering::Relaxed);
                        false
                    }),
                ),
                None => connection.progress_handler(0, None::<fn() -> bool>),
            }
        }
    };
    watch(Some(count.clone()));
    work();
    watch(None);
    count.load(Ordering::Relaxed)
}

/// A library of `files` saved files that are all missing from disk (the dear
/// case: every read also looks for a shared copy) and one playlist of ten.
fn library(files: usize) -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open_for_test(&directory.path().join("library.sqlite")).unwrap();
    let mut tracks = Vec::new();
    for i in 0..files {
        let id = format!("song-{i:05}");
        let track = Track {
            id: format!("manual:{id}"),
            provider: "manual".into(),
            provider_id: id.clone(),
            title: format!("Title {i}"),
            artist: format!("Artist {}", i % 50),
            duration_seconds: Some(200.),
            ..Default::default()
        };
        let asset: LocalAsset = serde_json::from_value(serde_json::json!({
            "id": format!("asset-{i:05}"), "recordingId": "",
            "path": directory.path().join(format!("{id}.flac")), "hash": id,
            "sourceCodec": "flac", "finalCodec": "flac", "sourceBitrate": null,
            "finalBitrate": null, "durationSeconds": 200.0, "processing": "complete",
            "track": track,
        }))
        .unwrap();
        store.save_asset(&asset).unwrap();
        if i < 10 {
            tracks.push(store.get_track(&format!("manual:{id}")).unwrap().unwrap());
        }
    }
    let playlist = store.create_collection("Mine").unwrap();
    store.add_to_collection(&playlist.id, &tracks).unwrap();
    (directory, store)
}

#[test]
fn reading_the_next_playlist_song_does_not_grow_with_the_library() {
    let cost = |files| {
        let (_directory, store) = library(files);
        let next = || {
            let mut pass = store.user_playlist_pass().unwrap();
            let found = store.next_user_playlist_track(&mut pass, |_| true);
            assert!(found.unwrap().is_some());
        };
        next(); // Keys for newly saved files are worked out once.
        steps(&store, next)
    };
    let (small, large) = (cost(100), cost(2_000));
    assert!(
        large <= small * 2 + 10,
        "{small} thousand steps with 100 files, {large} with 2,000"
    );
}

/// Files that have neither a current key nor a note that one is due.
fn hidden(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM local_assets a JOIN recordings r ON r.id=a.recording_id
         WHERE NOT EXISTS(SELECT 1 FROM local_asset_match_keys k WHERE k.asset_id=a.id AND k.revision=1)
           AND NOT EXISTS(SELECT 1 FROM local_asset_match_keys_pending p WHERE p.asset_id=a.id)",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

fn waiting(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM local_asset_match_keys_pending",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

fn title_key_of(store: &Store, asset: &str) -> String {
    let conn = store.lock_connection().unwrap();
    local_matches::ensure_asset_keys(&conn).unwrap();
    conn.query_row(
        "SELECT title_key FROM local_asset_match_keys WHERE asset_id=?1",
        [asset],
        |row| row.get(0),
    )
    .unwrap()
}

// A marker that wrongly says "current" would silently stop songs from finding
// their files, so every kind of write must leave a note, also from a program
// that knows nothing of these tables (an older Burrata after a rollback).
#[test]
fn no_write_can_leave_a_file_without_a_key_unnoticed() {
    let (directory, store) = library(4);
    title_key_of(&store, "asset-00000");
    assert_eq!(waiting(&store.lock_connection().unwrap()), 0);
    let path = directory.path().join("library.sqlite");
    let other = Connection::open(&path).unwrap();
    for (case, write) in [
        ("payload", "UPDATE local_assets SET payload=json_set(payload,'$.track.title','Changed tags') WHERE id='asset-00001'"),
        ("title set by hand", "UPDATE recordings SET manual_metadata='{\"title\":\"Hand written\"}' WHERE id=(SELECT recording_id FROM local_assets WHERE id='asset-00001')"),
        ("moved to another recording", "UPDATE local_assets SET recording_id=(SELECT recording_id FROM local_assets WHERE id='asset-00003') WHERE id='asset-00002'"),
        ("new id", "UPDATE local_assets SET id='asset-renamed' WHERE id='asset-00002'"),
        ("copied row", "INSERT INTO local_assets(id,recording_id,path,hash,payload) SELECT 'asset-copy',recording_id,path||'.copy',hash,payload FROM local_assets WHERE id='asset-00000'"),
        ("keys cleared", "DELETE FROM local_asset_match_keys"),
        ("file removed", "DELETE FROM local_assets WHERE id='asset-copy'"),
    ] {
        other.execute(write, []).unwrap();
        let conn = store.lock_connection().unwrap();
        assert_eq!(hidden(&conn), 0, "{case}");
        local_matches::ensure_asset_keys(&conn).unwrap();
        assert_eq!((hidden(&conn), waiting(&conn)), (0, 0), "{case}");
    }
    assert_eq!(title_key_of(&store, "asset-00001"), "hand written");

    // A new key revision makes a whole pass again.
    other
        .execute_batch("UPDATE local_asset_match_keys_state SET revision=0; UPDATE local_asset_match_keys SET revision=0")
        .unwrap();
    let conn = store.lock_connection().unwrap();
    local_matches::ensure_asset_keys(&conn).unwrap();
    assert_eq!((hidden(&conn), waiting(&conn)), (0, 0));

    // A restored backup is a copy of the database, notes included.
    let copy = directory.path().join("restored.sqlite");
    conn.execute(
        "UPDATE local_assets SET payload=payload||' ' WHERE id='asset-00000'",
        [],
    )
    .unwrap();
    conn.execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
        .unwrap();
    drop(conn);
    let restored = Store::open_for_test(&copy).unwrap();
    let conn = restored.lock_connection().unwrap();
    assert_eq!(hidden(&conn), 0);
}
