use super::*;

fn db() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_for_test(&dir.path().join("local-matches.sqlite")).unwrap();
    (dir, store)
}

fn track(id: &str, provider: &str, title: &str, artist: &str, duration: Option<f64>) -> Track {
    Track {
        id: format!("{provider}:{id}"),
        provider: provider.into(),
        provider_id: id.into(),
        source_url: format!("https://example.test/{provider}/{id}"),
        title: title.into(),
        artist: artist.into(),
        duration_seconds: duration,
        ..Default::default()
    }
}

fn request() -> Track {
    let mut track = track(
        "1234567890123456789012",
        "spotify",
        "Baba - Extended Mix",
        "Amadou & Mariam",
        Some(294.214),
    );
    track.album = Some("Requested Provider Album".into());
    track
}

fn asset(
    id: &str,
    title: &str,
    version: Option<&str>,
    artist: &str,
    duration: Option<f64>,
    isrc: Option<&str>,
    path: &std::path::Path,
    create_file: bool,
) -> LocalAsset {
    if create_file {
        std::fs::write(path, b"registered local audio fixture").unwrap();
    }
    let hash = if create_file {
        burrata_core::file_identity::hash_file(path).unwrap()
    } else {
        format!("hash-{id}")
    };
    let mut track = track(&format!("asset-{id}"), "local", title, artist, duration);
    track.version = version.map(str::to_owned);
    track.isrc = isrc.map(str::to_owned);
    track.album = Some("File Tag Album".into());
    track.bpm = Some(99.);
    track.key = Some("Cm".into());
    LocalAsset {
        id: id.into(),
        recording_id: track.id.clone(),
        path: path.to_string_lossy().into_owned(),
        hash,
        source_codec: "flac".into(),
        final_codec: "flac".into(),
        source_bitrate: None,
        final_bitrate: None,
        sample_rate: Some(48_000),
        channels: Some(2),
        bit_depth: Some(24),
        duration_seconds: duration,
        size_bytes: Some(1024),
        bitrate_origin: Some("stream".into()),
        processing: "managed copy".into(),
        track,
    }
}

fn add_matching_asset(dir: &tempfile::TempDir, store: &Store, id: &str) {
    let path = dir.path().join(format!("{id}.flac"));
    store
        .save_asset(&asset(
            id,
            "Baba",
            Some("Extended Mix"),
            "Amadou & Mariam",
            Some(294.2405),
            None,
            &path,
            true,
        ))
        .unwrap();
}

fn page(
    store: &Store,
    view: &str,
    collection_id: Option<&str>,
    availability: Option<&str>,
    provider: Option<&str>,
) -> Vec<Track> {
    store
        .list_tracks_page(
            view,
            collection_id,
            100,
            0,
            None,
            None,
            None,
            None,
            None,
            availability,
            provider,
        )
        .unwrap()
        .0
}

#[test]
fn exact_cross_provider_file_hydrates_without_merging_recordings() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    add_matching_asset(&dir, &store, "baba-file");

    assert_ne!(
        store.recording_id(&requested.id).unwrap(),
        store.recording_id("local:asset-baba-file").unwrap(),
        "a local exact match must not merge catalog recordings"
    );

    let loaded = store.get_track(&requested.id).unwrap().unwrap();
    assert_eq!(loaded.id, requested.id);
    assert_eq!(loaded.title, "Baba - Extended Mix");
    assert_eq!(loaded.album.as_deref(), Some("Requested Provider Album"));
    assert_eq!(loaded.bpm, requested.bpm);
    assert_eq!(loaded.key, requested.key);
    assert_eq!(loaded.asset_id.as_deref(), Some("baba-file"));
    assert_eq!(
        loaded.local_path.as_deref(),
        Some(dir.path().join("baba-file.flac").to_string_lossy().as_ref())
    );

    let ids = vec![
        requested.id.clone(),
        "missing:track".into(),
        requested.id.clone(),
    ];
    let loaded_many = store.get_tracks(&ids).unwrap();
    assert_eq!(loaded_many.len(), 2);
    assert!(loaded_many.iter().all(|track| track.id == requested.id));
    assert!(loaded_many
        .iter()
        .all(|track| track.asset_id.as_deref() == Some("baba-file")));

    let files = store.list_track_files(&requested.id).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].id, "baba-file");
    assert_eq!(
        files[0].path,
        dir.path()
            .join("baba-file.flac")
            .to_string_lossy()
            .into_owned()
    );
}

#[test]
fn present_files_need_no_match_index_check() {
    let (dir, store) = db();
    add_matching_asset(&dir, &store, "present");
    store
        .lock_connection()
        .unwrap()
        .execute("DELETE FROM local_asset_match_keys", [])
        .unwrap();
    history_counts::take();
    let files = store.list_assets().unwrap();
    assert_eq!(files.len(), 1);
    let groups = store
        .list_track_files_for_recordings(&[files[0].recording_id.clone()])
        .unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].files[0].id, "present");
    assert_eq!(history_counts::take().2, 0);
}

#[test]
fn recording_file_batch_checks_match_keys_once_with_missing_files() {
    let (dir, store) = db();
    let requested = request();
    let unmatched = track(
        "unmatched",
        "fixture",
        "Different title",
        "Artist",
        Some(180.0),
    );
    store.save_track(&requested).unwrap();
    store.save_track(&unmatched).unwrap();
    for id in ["missing-first", "missing-second"] {
        let mut missing = asset(
            id,
            "Baba",
            None,
            &requested.artist,
            None,
            None,
            &dir.path().join(format!("{id}.flac")),
            false,
        );
        missing.track = requested.clone();
        missing.recording_id = requested.id.clone();
        store.save_asset(&missing).unwrap();
    }
    add_matching_asset(&dir, &store, "replacement");

    let ids = [
        requested.id.clone(),
        unmatched.id.clone(),
        requested.id.clone(),
    ];
    let other_writer = Connection::open(dir.path().join("local-matches.sqlite")).unwrap();
    store
        .lock_connection()
        .unwrap()
        .busy_timeout(std::time::Duration::from_millis(50))
        .unwrap();
    for cold in [true, false] {
        if cold {
            store
                .lock_connection()
                .unwrap()
                .execute("DELETE FROM local_asset_match_keys", [])
                .unwrap();
        } else {
            // Warm key reads and TEMP updates do not require a main write lock.
            other_writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        }
        history_counts::take();
        let groups = store.list_track_files_for_recordings(&ids).unwrap();
        assert_eq!(history_counts::take().2, 1, "cold keys: {cold}");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].track_id, unmatched.id);
        assert!(groups[0].files.is_empty());
        assert_eq!(groups[1].track_id, requested.id);
        assert_eq!(
            groups[1]
                .files
                .iter()
                .map(|file| file.id.as_str())
                .collect::<Vec<_>>(),
            ["missing-second", "missing-first", "replacement"],
        );
        if !cold {
            assert_eq!(store.list_assets().unwrap().len(), 3);
            other_writer.execute_batch("ROLLBACK").unwrap();
        }
    }
}

#[test]
fn file_batches_pick_up_deleted_and_changed_records_before_hydration() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization, TransactionOperation};

    for by_recording in [true, false] {
        let (dir, store) = db();
        let register = |id: &str| {
            let mut file = asset(
                id,
                id,
                None,
                "Artist",
                Some(190.),
                None,
                &dir.path().join(format!("{id}.flac")),
                false,
            );
            file.track = track(id, "local", id, "Artist", Some(190.));
            file.recording_id = file.track.id.clone();
            store.save_asset(&file).unwrap();
            file
        };
        let mut keep = register("kept");
        let remove = register("removed");
        let ids = [keep.track.id.clone(), remove.track.id.clone()];
        let other = Store::open_for_test(&dir.path().join("local-matches.sqlite")).unwrap();
        // Change both records just as the first writer batch starts. The
        // queued IDs are still in order, but both payloads are now stale.
        let mut once = true;
        store
            .lock_connection()
            .unwrap()
            .authorizer(Some(move |ctx: AuthContext<'_>| {
                if matches!(
                    ctx.action,
                    AuthAction::Transaction {
                        operation: TransactionOperation::Begin
                    }
                ) && std::mem::take(&mut once)
                {
                    other
                        .remove_missing_track_file_record(&remove.track.id, &remove.id)
                        .unwrap();
                    keep.hash = "updated".to_owned();
                    other.save_asset(&keep).unwrap();
                }
                Authorization::Allow
            }));
        let files = if by_recording {
            let mut groups = store.list_track_files_for_recordings(&ids).unwrap();
            assert_eq!(groups.len(), 2);
            assert_eq!(groups[1].track_id, ids[1]);
            assert!(groups[1].files.is_empty());
            groups.remove(0).files
        } else {
            store.list_assets().unwrap()
        };
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].id, "kept");
        assert_eq!(files[0].hash, "updated");
    }
}

#[test]
fn cold_file_batches_recover_after_a_competing_wal_commit() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    for by_recording in [true, false] {
        let (dir, store) = db();
        let requested = request();
        store.save_track(&requested).unwrap();
        for index in 0..8 {
            let id = format!("missing-{index}");
            let mut missing = asset(
                &id,
                "Baba",
                None,
                &requested.artist,
                None,
                None,
                &dir.path().join(format!("{id}.flac")),
                false,
            );
            missing.track = requested.clone();
            missing.recording_id = requested.id.clone();
            store.save_asset(&missing).unwrap();
        }
        add_matching_asset(&dir, &store, "replacement");
        let other = Connection::open(dir.path().join("local-matches.sqlite")).unwrap();
        other
            .execute_batch(
                "DELETE FROM local_asset_match_keys;
                 CREATE TABLE racing_writer(probe INTEGER);",
            )
            .unwrap();
        {
            let writer = store.lock_connection().unwrap();
            let mut race_once = true;
            // A real commit after the reader has seen missing keys. SQLite
            // will reject promotion of that old WAL snapshot to a writer.
            writer.authorizer(Some(move |ctx: AuthContext<'_>| {
                if matches!(
                    ctx.action,
                    AuthAction::Insert {
                        table_name: "local_asset_match_keys"
                    }
                ) && std::mem::take(&mut race_once)
                {
                    other
                        .execute("INSERT INTO racing_writer VALUES(1)", [])
                        .unwrap();
                }
                Authorization::Allow
            }));
        }
        history_counts::take();
        let listed = if by_recording {
            let mut groups = store
                .list_track_files_for_recordings(&[requested.id])
                .unwrap();
            assert_eq!(groups.len(), 1);
            groups.remove(0).files
        } else {
            store.list_assets().unwrap()
        };
        assert_eq!(listed.len(), 9);
        assert!(listed
            .iter()
            .all(|row| row.track.asset_id.as_deref() == Some("replacement")));
        let checks = history_counts::take().2;
        let (commits, indexed): (u32, u32) = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM racing_writer), (SELECT COUNT(*) FROM local_asset_match_keys)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(commits, 1);
        assert!(
            checks <= 2,
            "stale snapshot retried {checks} times, by recording: {by_recording}"
        );
        assert_eq!(indexed, 9);
    }
}

#[test]
fn asset_listing_releases_its_reader_before_matching_on_the_writer() {
    use rusqlite::hooks::{AuthContext, Authorization};
    use std::sync::{Arc, OnceLock};

    let (dir, store) = db();
    let store = Arc::new(store);
    assert!(!store.read_connections.is_empty());
    store
        .save_asset(&asset(
            "missing",
            "Missing",
            None,
            "Artist",
            Some(180.),
            None,
            &dir.path().join("missing.flac"),
            false,
        ))
        .unwrap();
    // Observe the *first* statement on the writer. No timing or second
    // thread is needed to see whether this request still holds a reader.
    let available = Arc::new(OnceLock::new());
    let observation = available.clone();
    let weak = Arc::downgrade(&store);
    store
        .lock_connection()
        .unwrap()
        .authorizer(Some(move |_: AuthContext<'_>| {
            observation.get_or_init(|| {
                weak.upgrade()
                    .unwrap()
                    .read_connections
                    .iter()
                    .all(|reader| reader.try_lock().is_ok())
            });
            Authorization::Allow
        }));
    let rows = store.list_assets().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].track.local_availability, "missing");
    assert_eq!(available.get(), Some(&true));
}

#[test]
fn batch_key_checks_follow_the_snapshot_and_retry_after_a_failed_backfill() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    let mut missing = asset(
        "missing",
        "Baba",
        None,
        &requested.artist,
        None,
        None,
        &dir.path().join("missing.flac"),
        false,
    );
    missing.track = requested.clone();
    missing.recording_id = requested.id.clone();
    store.save_asset(&missing).unwrap();
    add_matching_asset(&dir, &store, "replacement");

    let conn = store.lock_connection().unwrap();
    let read = || {
        history_counts::take();
        let rows = hydrate_track_batches(
            store.hooks.as_ref(),
            &conn,
            vec![requested.clone(); 401],
            false,
        )
        .unwrap();
        assert_eq!(rows.len(), 401);
        assert!(rows.iter().all(|row| row.id == requested.id
            && row.asset_id.as_deref() == Some("replacement")
            && row.local_availability == "available"));
        history_counts::take().2
    };
    assert!(conn.is_autocommit());
    assert_eq!(read(), 3, "autocommit needs a fresh check in each chunk");

    let tx = conn.unchecked_transaction().unwrap();
    tx.execute("DELETE FROM local_asset_match_keys", [])
        .unwrap();
    // Block only the first backfill. The first chunk must find the same file
    // using the fallback, the second repairs the keys and the third reuses them.
    let mut fail_once = true;
    tx.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Insert {
            table_name: "local_asset_match_keys",
        } if std::mem::take(&mut fail_once) => Authorization::Deny,
        _ => Authorization::Allow,
    }));
    assert_eq!(read(), 2);
    let repaired: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM local_asset_match_keys WHERE asset_id='replacement')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(repaired);
    assert_eq!(read(), 1, "a new batch checks its own snapshot");
}

#[test]
fn list_assets_batches_missing_file_key_checks_and_keeps_hydration() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    for pooled in [true, false] {
        let (dir, mut store) = db();
        assert!(!store.read_connections.is_empty());
        if !pooled {
            store.read_connections.clear();
        }
        let requested = request();
        let canonical = track(
            "canonical-asset-list",
            "fixture",
            &requested.title,
            &requested.artist,
            requested.duration_seconds,
        );
        store.save_track(&requested).unwrap();
        store.save_track(&canonical).unwrap();
        store
            .merge_recordings(&canonical.id, std::slice::from_ref(&requested.id))
            .unwrap();
        let missing_file = |id: &str, source: &Track| {
            let mut file = asset(
                id,
                &source.title,
                None,
                &source.artist,
                None,
                None,
                &dir.path().join(format!("{id}.flac")),
                false,
            );
            file.track = source.clone();
            file.recording_id = "legacy-payload-identity".into();
            store.save_asset(&file).unwrap();
        };
        missing_file("oldest-missing", &requested);
        add_matching_asset(&dir, &store, "replacement");
        for index in 0..199 {
            let id = format!("unmatched-{index:03}");
            let track = track(&id, "fixture", "Unmatched", "Another artist", None);
            missing_file(&id, &track);
        }
        missing_file("newest-missing", &requested);

        // The first file uses the same exact match via a payload scan when
        // repair fails. The next file retries, and the next batch checks again.
        store
            .lock_connection()
            .unwrap()
            .execute("DELETE FROM local_asset_match_keys", [])
            .unwrap();
        let mut fail_once = true;
        store
            .lock_connection()
            .unwrap()
            .authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
                AuthAction::Insert {
                    table_name: "local_asset_match_keys",
                } if std::mem::take(&mut fail_once) => Authorization::Deny,
                _ => Authorization::Allow,
            }));
        history_counts::take();
        let listed = store.list_assets().unwrap();
        assert_eq!(history_counts::take().2, 3, "read pool: {pooled}");
        assert_eq!(listed.len(), 202);
        assert_eq!(listed[0].id, "newest-missing");
        assert_eq!(listed[200].id, "replacement");
        assert_eq!(listed[201].id, "oldest-missing");
        for index in [0, 201] {
            let file = &listed[index];
            assert_eq!(file.recording_id, canonical.id);
            assert_eq!(file.track.id, requested.id);
            assert_eq!(file.track.album, requested.album);
            assert_eq!(file.track.source_url, requested.source_url);
            assert_eq!(file.track.bpm, requested.bpm);
            assert_eq!(file.track.key, requested.key);
            assert_eq!(file.track.asset_id.as_deref(), Some("replacement"));
            assert_eq!(file.track.local_availability, "available");
            assert_eq!(
                file.track.local_path.as_deref(),
                Some(listed[200].path.as_str())
            );
            assert!(!std::path::Path::new(&file.path).exists());
        }
        assert_eq!(listed[1].id, "unmatched-198");
        assert_eq!(listed[1].track.asset_id.as_deref(), Some("unmatched-198"));
        assert_eq!(listed[1].track.local_availability, "missing");
        assert!(listed[1].track.local_path.is_none());
        let (canonical_id, replacement_is_indexed): (String, bool) = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT l.recording_id, EXISTS(SELECT 1 FROM local_asset_match_keys k WHERE k.asset_id='replacement') FROM catalog_listings l WHERE l.id=?1",
                [&requested.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(canonical_id, canonical.id);
        assert!(replacement_is_indexed);
        history_counts::take();
        assert_eq!(store.list_assets().unwrap().len(), listed.len());
        assert_eq!(
            history_counts::take().2,
            2,
            "warm keys, read pool: {pooled}"
        );
    }
}

#[test]
fn history_filters_follow_shared_file_replacement_of_missing_tags() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    let mut missing = asset(
        "missing",
        "Baba",
        None,
        &requested.artist,
        None,
        None,
        &dir.path().join("missing.flac"),
        false,
    );
    missing.track = requested.clone();
    missing.recording_id = requested.id.clone();
    missing.track.album = Some("Offline tags".into());
    missing.track.provenance = serde_json::json!({"autotag": {}});
    store.save_asset(&missing).unwrap();
    for shared in [false, true] {
        if shared {
            add_matching_asset(&dir, &store, "replacement");
        }
        let hydrated = store.get_track(&requested.id).unwrap().unwrap();
        assert_eq!(hydrated.local_availability == "available", shared);
        for text in [false, true] {
            let results = store
                .history_lookup(&[&requested.id], text, true, |track| {
                    !text || track.album == requested.album
                })
                .unwrap();
            let HistoryLookup::Current {
                metadata,
                available,
            } = &results[&requested.id]
            else {
                panic!("expected a current listing")
            };
            assert_eq!(*available, shared);
            if text {
                assert_eq!(metadata.as_ref().unwrap().album, hydrated.album);
            } else {
                assert!(metadata.is_none());
            }
        }
    }
}

#[test]
fn a_playback_match_is_not_a_file_the_track_owns() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    add_matching_asset(&dir, &store, "baba-file");
    let listed = store.list_track_files(&requested.id).unwrap();
    assert!(listed.iter().any(|file| file.id == "baba-file"));
    assert!(store
        .owned_track_file(&requested.id, "baba-file")
        .unwrap()
        .is_none());
    assert!(store
        .owned_track_file("local:asset-baba-file", "baba-file")
        .unwrap()
        .is_some());
}

#[test]
fn local_and_not_local_filters_include_cross_provider_matches_in_library_and_collection() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    add_matching_asset(&dir, &store, "baba-filter-file");
    let collection = store
        .create_collection("Local match filter fixture")
        .unwrap();
    store
        .add_to_collection(&collection.id, std::slice::from_ref(&requested))
        .unwrap();

    for (view, collection_id) in [
        ("library", None),
        ("collection", Some(collection.id.as_str())),
    ] {
        let local = page(&store, view, collection_id, Some("local"), None);
        assert!(local.iter().any(|track| track.id == requested.id));
        let not_local = page(&store, view, collection_id, Some("not-local"), None);
        assert!(!not_local.iter().any(|track| track.id == requested.id));
        let local_provider = page(&store, view, collection_id, None, Some("local"));
        assert!(local_provider.iter().any(|track| track.id == requested.id));
    }

    let hydrated = store.get_track(&requested.id).unwrap().unwrap();
    assert_eq!(hydrated.local_availability, "available");
    assert_eq!(hydrated.asset_id.as_deref(), Some("baba-filter-file"));
}

#[test]
fn missing_files_and_ambiguous_matches_are_not_hydrated() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    let missing_path = dir.path().join("missing.flac");
    store
        .save_asset(&asset(
            "missing-file",
            "Baba",
            Some("Extended Mix"),
            "Amadou & Mariam",
            Some(294.2405),
            None,
            &missing_path,
            false,
        ))
        .unwrap();
    assert!(store
        .get_track(&requested.id)
        .unwrap()
        .unwrap()
        .asset_id
        .is_none());

    let first_path = dir.path().join("ambiguous-first.flac");
    let second_path = dir.path().join("ambiguous-second.flac");
    store
        .save_asset(&asset(
            "ambiguous-first",
            "Baba",
            Some("Extended Mix"),
            "Amadou & Mariam",
            Some(294.2405),
            None,
            &first_path,
            true,
        ))
        .unwrap();
    store
        .save_asset(&asset(
            "ambiguous-second",
            "Baba",
            Some("Extended Mix"),
            "Amadou & Mariam",
            Some(294.2405),
            None,
            &second_path,
            true,
        ))
        .unwrap();
    let loaded = store.get_track(&requested.id).unwrap().unwrap();
    assert!(
        loaded.asset_id.is_none(),
        "ambiguous local evidence must fail closed"
    );
    assert!(loaded.local_path.is_none());
}

#[test]
fn incompatible_edition_artist_isrc_or_unknown_runtime_does_not_match() {
    let cases = [
        (
            "different-mix",
            "Baba",
            Some("Live Mix"),
            "Amadou & Mariam",
            Some(294.2405),
            None,
        ),
        (
            "short-edit",
            "Baba",
            Some("Short Edit"),
            "Amadou & Mariam",
            Some(230.0),
            None,
        ),
        (
            "shortened-runtime",
            "Baba",
            Some("Extended Mix"),
            "Amadou & Mariam",
            Some(245.0),
            None,
        ),
        (
            "wrong-artist",
            "Baba",
            Some("Extended Mix"),
            "Different Artist",
            Some(294.2405),
            None,
        ),
        (
            "isrc-conflict",
            "Baba",
            Some("Extended Mix"),
            "Amadou & Mariam",
            Some(294.2405),
            Some("USAAA0000001"),
        ),
        (
            "unknown-runtime",
            "Baba",
            Some("Extended Mix"),
            "Amadou & Mariam",
            None,
            None,
        ),
    ];
    for (id, title, version, artist, duration, isrc) in cases {
        let (dir, store) = db();
        let mut requested = request();
        if id == "isrc-conflict" {
            requested.isrc = Some("GBBBB0000002".into());
        }
        store.save_track(&requested).unwrap();
        let path = dir.path().join(format!("{id}.flac"));
        store
            .save_asset(&asset(
                id, title, version, artist, duration, isrc, &path, true,
            ))
            .unwrap();
        let loaded = store.get_track(&requested.id).unwrap().unwrap();
        assert!(
            loaded.asset_id.is_none(),
            "{id} must not be treated as the same recording"
        );
        assert!(loaded.local_path.is_none(), "{id}");
    }
}

#[test]
fn no_isrc_exact_identity_respects_balanced_flexible_and_exact_modes_without_merging() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    add_matching_asset(&dir, &store, "mode-policy-file");
    let requested_recording = store.recording_id(&requested.id).unwrap();
    let asset_recording = store.recording_id("local:asset-mode-policy-file").unwrap();
    assert_ne!(requested_recording, asset_recording);

    for (level, expected_available) in [
        (burrata_core::recording_match::MatchLevel::Balanced, true),
        (burrata_core::recording_match::MatchLevel::Flexible, true),
        // Exact is no longer a user setting: a stored Exact is Strict.
        (burrata_core::recording_match::MatchLevel::Exact, true),
    ] {
        let mut settings = store.settings().unwrap();
        settings.matching_level = level;
        store.save_settings(&settings).unwrap();
        let loaded = store.get_track(&requested.id).unwrap().unwrap();
        assert_eq!(
            loaded.asset_id.as_deref() == Some("mode-policy-file"),
            expected_available,
            "unexpected local match under {level:?}"
        );
        assert_eq!(
            loaded.local_path.is_some(),
            expected_available,
            "path availability should follow the current policy"
        );
        assert_eq!(
            store.recording_id(&requested.id).unwrap(),
            requested_recording
        );
        assert_eq!(
            store.recording_id("local:asset-mode-policy-file").unwrap(),
            asset_recording
        );
    }
}

#[test]
fn retained_audio_candidate_mismatch_overrides_matching_local_file_tags() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    let path = dir.path().join("tag-match-wrong-source.flac");
    let mut tagged = asset(
        "tag-match-wrong-source",
        "Baba",
        Some("Extended Mix"),
        "Amadou & Mariam",
        Some(294.2405),
        None,
        &path,
        true,
    );
    let observed_source = burrata_core::models::Candidate {
        id: "youtube:wrong-recording".into(),
        provider: "youtube".into(),
        url: "https://www.youtube.com/watch?v=wrong-recording".into(),
        title: "Different Song".into(),
        uploader: Some("Different Artist".into()),
        duration_seconds: Some(294.2405),
        source_metadata: Some(serde_json::json!({
            "track": "Different Song",
            "artist": "Different Artist",
            "artists": ["Different Artist"],
            "artistCount": 1,
            "duration": 294.2405,
            "sourceMetadataOrigin": "ytDlpFullInfo"
        })),
        ..Default::default()
    };
    tagged.track.provenance["audioCandidate"] = serde_json::to_value(observed_source).unwrap();
    store.save_asset(&tagged).unwrap();

    let loaded = store.get_track(&requested.id).unwrap().unwrap();
    assert!(
        loaded.asset_id.is_none(),
        "stale matching tags cannot override the retained source"
    );
    assert!(loaded.local_path.is_none());
}

#[test]
fn cross_recording_match_requires_measured_asset_duration_but_canonical_file_does_not() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    let path = dir.path().join("unmeasured-cross-file.flac");
    let mut unmeasured = asset(
        "unmeasured-cross-file",
        "Baba",
        Some("Extended Mix"),
        "Amadou & Mariam",
        Some(294.2405),
        None,
        &path,
        true,
    );
    unmeasured.duration_seconds = None;
    assert!(unmeasured.track.duration_seconds.is_some());
    store.save_asset(&unmeasured).unwrap();
    let loaded = store.get_track(&requested.id).unwrap().unwrap();
    assert!(loaded.asset_id.is_none());
    assert!(loaded.local_path.is_none());

    let (canonical_dir, canonical_store) = db();
    let canonical = request();
    canonical_store.save_track(&canonical).unwrap();
    let canonical_path = canonical_dir.path().join("canonical-unmeasured.flac");
    let mut own_asset = asset(
        "canonical-unmeasured",
        &canonical.title,
        None,
        &canonical.artist,
        canonical.duration_seconds,
        None,
        &canonical_path,
        true,
    );
    own_asset.recording_id = canonical.id.clone();
    own_asset.track = canonical.clone();
    own_asset.duration_seconds = None;
    canonical_store.save_asset(&own_asset).unwrap();
    let canonical_loaded = canonical_store.get_track(&canonical.id).unwrap().unwrap();
    assert_eq!(
        canonical_loaded.asset_id.as_deref(),
        Some("canonical-unmeasured")
    );
    assert_eq!(
        canonical_loaded.local_path.as_deref(),
        Some(canonical_path.to_str().unwrap())
    );
}

#[test]
fn local_match_indexes_allow_raw_sqlite_backup_integrity_and_writes() {
    let (dir, store) = db();
    store.save_track(&request()).unwrap();
    add_matching_asset(&dir, &store, "portable-index");
    drop(store);

    // Backup/restore and older app connections do not register our query UDFs.
    let conn = Connection::open(dir.path().join("local-matches.sqlite")).unwrap();
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    conn.execute("UPDATE local_assets SET payload=payload", [])
        .unwrap();
    conn.execute("UPDATE catalog_listings SET metadata=metadata", [])
        .unwrap();
    conn.execute("UPDATE recordings SET manual_metadata=manual_metadata", [])
        .unwrap();
}

fn key_rows(store: &Store) -> i64 {
    store
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM local_asset_match_keys", [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn persisted_match_keys_follow_asset_and_manual_metadata_changes() {
    let (dir, store) = db();
    let requested = request();
    store.save_track(&requested).unwrap();
    add_matching_asset(&dir, &store, "baba-keys-file");
    let hydrated = |store: &Store| {
        store
            .get_track(&requested.id)
            .unwrap()
            .unwrap()
            .asset_id
            .is_some()
    };
    assert!(hydrated(&store));
    assert_eq!(key_rows(&store), 1);

    // A manual edit of the file's title is picked up by the next lookup...
    {
        let conn = store.connection.lock().unwrap();
        conn.execute(
            "UPDATE recordings SET manual_metadata=json_object('title','Something Else') WHERE id='local:asset-baba-keys-file'",
            [],
        )
        .unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM local_asset_match_keys", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "the trigger drops the stale key"
        );
    }
    assert!(!hydrated(&store));
    // ...and undoing it restores the match.
    store
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE recordings SET manual_metadata='{}' WHERE id='local:asset-baba-keys-file'",
            [],
        )
        .unwrap();
    assert!(hydrated(&store));
    assert_eq!(key_rows(&store), 1);

    // A profile from before the table existed is backfilled on open, and the
    // triggers are recreated; deleting the asset removes its key.
    let path = dir.path().join("local-matches.sqlite");
    {
        let conn = store.connection.lock().unwrap();
        conn.execute_batch(
            "DROP TRIGGER local_asset_match_keys_asset_update; DROP TRIGGER local_asset_match_keys_asset_delete; DROP TRIGGER local_asset_match_keys_manual_update; DROP TABLE local_asset_match_keys;",
        )
        .unwrap();
    }
    drop(store);
    let store = Store::open_for_test(&path).unwrap();
    assert_eq!(key_rows(&store), 1, "backfilled when the store opens");
    assert!(hydrated(&store));
    store
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM local_assets WHERE id='baba-keys-file'", [])
        .unwrap();
    assert_eq!(key_rows(&store), 0);
}
