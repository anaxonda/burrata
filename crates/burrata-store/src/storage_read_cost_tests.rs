use super::*;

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
        store.steps_for_test(next)
    };
    let (small, large) = (cost(100), cost(2_000));
    assert!(
        large <= small * 2 + 10,
        "{small} hundred steps with 100 files, {large} with 2,000"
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

#[test]
fn a_file_without_its_recording_costs_reads_nothing_and_is_keyed_when_it_appears() {
    let (directory, store) = library(2_000);
    title_key_of(&store, "asset-00000");
    let path = directory.path().join("library.sqlite");
    let other = Connection::open(&path).unwrap();
    other.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    let recording: String = other
        .query_row(
            "SELECT recording_id FROM local_assets WHERE id='asset-00001'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    other
        .execute(
            "UPDATE local_assets SET recording_id='late' WHERE id='asset-00001'",
            [],
        )
        .unwrap();

    // Another writer holds the lock: a read that tried to write would fail.
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let cost = store.steps_for_test(|| {
        let conn = store.lock_connection().unwrap();
        for _ in 0..100 {
            local_matches::ensure_asset_keys(&conn).unwrap();
        }
    });
    assert!(cost < 100, "{cost} hundred steps for 100 reads");
    other.execute_batch("ROLLBACK").unwrap();

    other
        .execute("UPDATE recordings SET id='late' WHERE id=?1", [&recording])
        .unwrap();
    assert!(!title_key_of(&store, "asset-00001").is_empty());
    assert_eq!(waiting(&store.lock_connection().unwrap()), 0);
}

#[test]
fn a_read_only_connection_with_files_to_key_fails_as_before_and_changes_nothing() {
    let (directory, store) = library(20);
    title_key_of(&store, "asset-00000");
    let path = directory.path().join("library.sqlite");
    let other = Connection::open(&path).unwrap();
    other
        .execute(
            "UPDATE local_assets SET payload=payload||' ' WHERE id='asset-00000'",
            [],
        )
        .unwrap();
    let conn = store.lock_connection().unwrap();
    conn.execute_batch("PRAGMA query_only=ON").unwrap();
    // Callers take the error to mean "scan the payloads instead".
    assert!(local_matches::ensure_asset_keys(&conn).is_err());
    assert!(conn.is_autocommit());
    assert_eq!(waiting(&conn), 1);
    conn.execute_batch("PRAGMA query_only=OFF").unwrap();
    local_matches::ensure_asset_keys(&conn).unwrap();
    assert_eq!((hidden(&conn), waiting(&conn)), (0, 0));
}

#[test]
fn a_whole_pass_over_many_files_keys_every_one() {
    let (_directory, store) = library(2_500);
    let conn = store.lock_connection().unwrap();
    conn.execute_batch(
        "DELETE FROM local_asset_match_keys; DELETE FROM local_asset_match_keys_state; DELETE FROM local_asset_match_keys_pending",
    )
    .unwrap();
    local_matches::ensure_asset_keys(&conn).unwrap();
    assert_eq!((hidden(&conn), waiting(&conn)), (0, 0));
}

#[test]
fn a_commit_during_a_list_rebuild_neither_fails_it_nor_is_forgotten() {
    let (directory, store) = library(20);
    let path = directory.path().join("library.sqlite");
    store.refresh_library_entities_if_dirty().unwrap();
    let title = move |title: &str| {
        let other = Connection::open(&path).unwrap();
        other
            .execute(
                "UPDATE recordings SET manual_metadata=json_object('title',?1)
                 WHERE id=(SELECT recording_id FROM local_assets WHERE id='asset-00000')",
                [title],
            )
            .unwrap();
    };
    title("Before");
    let during = title.clone();
    super::library::between_read_and_write(move || during("During"));
    store.refresh_library_entities_if_dirty().unwrap();
    assert_eq!(
        store.library_entities_change().unwrap(),
        1,
        "the later change is the user's and is still to be shown"
    );
    store.refresh_library_entities_if_dirty().unwrap();
    assert!(!store.library_entities_dirty().unwrap());
}

#[test]
fn enrichment_marks_the_lists_apart_from_the_users_own_changes() {
    let (_directory, store) = library(3);
    store.refresh_library_entities_if_dirty().unwrap();
    assert_eq!(store.library_entities_change().unwrap(), 0);
    let found = burrata_core::playlist_enrichment::EnrichmentFields {
        album: Some("Found album".into()),
        ..Default::default()
    };
    let source = serde_json::json!({"source": "test"});
    let filled = store
        .apply_playlist_enrichment("manual:song-00000", &found, &source)
        .unwrap();
    assert!(!filled.is_empty());
    assert_eq!(store.library_entities_change().unwrap(), 2);

    // A change of the user's counts as one, and enrichment after it keeps it so.
    store
        .lock_connection()
        .unwrap()
        .execute("UPDATE library_entity_state SET dirty=1", [])
        .unwrap();
    store
        .apply_playlist_enrichment("manual:song-00001", &found, &source)
        .unwrap();
    assert_eq!(store.library_entities_change().unwrap(), 1);
}

#[test]
fn a_rebuild_that_read_the_users_change_no_longer_counts_it_as_waiting() {
    let (directory, store) = library(20);
    let path = directory.path().join("library.sqlite");
    let enrichment = Store::open_for_test(&path).unwrap();
    store.refresh_library_entities_if_dirty().unwrap();
    let users_change = || {
        store
            .lock_connection()
            .unwrap()
            .execute("UPDATE library_entity_state SET dirty=1", [])
            .unwrap();
    };

    // Enrichment commits while the user's change is being built: what is left
    // is enrichment's own, and may wait.
    users_change();
    super::library::between_read_and_write(move || {
        let found = burrata_core::playlist_enrichment::EnrichmentFields {
            album: Some("Found album".into()),
            ..Default::default()
        };
        let filled = enrichment
            .apply_playlist_enrichment(
                "manual:song-00001",
                &found,
                &serde_json::json!({"source": "test"}),
            )
            .unwrap();
        assert!(!filled.is_empty());
    });
    store.refresh_library_entities_if_dirty().unwrap();
    assert_eq!(store.library_entities_change().unwrap(), 2);

    // A rebuild that fails has not shown the change.
    users_change();
    let breaker = Connection::open(&path).unwrap();
    breaker
        .execute_batch(
            "CREATE TRIGGER breaks BEFORE INSERT ON library_entities
             BEGIN SELECT RAISE(ABORT,'broken'); END",
        )
        .unwrap();
    assert!(store.refresh_library_entities_if_dirty().is_err());
    assert_eq!(store.library_entities_change().unwrap(), 1);
    breaker.execute_batch("DROP TRIGGER breaks").unwrap();
    store.refresh_library_entities_if_dirty().unwrap();
    assert_eq!(store.library_entities_change().unwrap(), 0);
}

// Rebuilding the artist and album lists costs seconds in a large library, so a
// write that changes nothing they show must not ask for it.
#[test]
fn only_writes_the_lists_can_see_ask_for_a_rebuild() {
    let (directory, store) = library(2);
    let other = Connection::open(directory.path().join("library.sqlite")).unwrap();
    let asks = |write: &str| {
        other
            .execute("UPDATE library_entity_state SET dirty=0", [])
            .unwrap();
        assert!(other.execute(write, []).unwrap() > 0, "{write}");
        let dirty: i64 = other
            .query_row("SELECT dirty FROM library_entity_state", [], |row| {
                row.get(0)
            })
            .unwrap();
        dirty != 0
    };
    let payload =
        |change: &str| format!("UPDATE local_assets SET payload={change} WHERE id='asset-00000'");
    for write in [
        payload("payload"),
        payload(
            "json_set(payload,'$.sampleRate',44100,'$.channels',2,'$.bitDepth',16,'$.sizeBytes',5)",
        ),
        payload("json_set(payload,'$.track.provenance.localAudioFactsHash','song-00000')"),
        payload("json_set(payload,'$.track.provenance.directoryBrowserFingerprint','x')"),
        "UPDATE local_assets SET path=path,hash=hash WHERE id='asset-00000'".into(),
    ] {
        assert!(!asks(&write), "{write}");
    }
    for write in [
        payload("json_set(payload,'$.track.album','Another album')"),
        payload("json_set(payload,'$.durationSeconds',201)"),
        payload("json_set(payload,'$.finalBitrate',900)"),
        "UPDATE local_assets SET path=path||'.moved' WHERE id='asset-00000'".into(),
        "UPDATE local_assets SET hash='changed' WHERE id='asset-00000'".into(),
        "DELETE FROM local_assets WHERE id='asset-00001'".into(),
    ] {
        assert!(asks(&write), "{write}");
    }
}
