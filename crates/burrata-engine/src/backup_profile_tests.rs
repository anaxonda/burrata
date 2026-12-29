//! Whole backup and restore runs over profiles that use device sync and
//! granted Android folders: archive on disk, staged restore, restart.
use super::*;
use crate::backup_archive::inspect_archive;
use burrata_store::storage::{
    device_sync::{SyncOp, ALL_CATEGORIES},
    locators::AssetLocator,
};
use rusqlite::Connection;

struct Profile {
    dir: tempfile::TempDir,
    store: Arc<Store>,
    history: Arc<PlaybackHistory>,
}

const ALL: [&str; 4] = ["library", "history", "settings", "playback"];

impl Profile {
    fn new() -> Self {
        Self::open(tempfile::tempdir().unwrap())
    }

    fn open(dir: tempfile::TempDir) -> Self {
        let store =
            Arc::new(crate::storage_open::open_store(&dir.path().join("burrata.sqlite")).unwrap());
        let history = Arc::new(
            PlaybackHistory::open_with_barrier(
                &dir.path().join("playback-history.sqlite"),
                store.library_write_barrier(),
            )
            .unwrap(),
        );
        store
            .register_sync_domain(Arc::new(crate::playback_history::HistorySync(
                history.clone(),
            )))
            .unwrap();
        Self {
            dir,
            store,
            history,
        }
    }

    /// The history file is gone and a new, empty one takes its place.
    fn lose_history(self) -> Self {
        let Self {
            dir,
            store,
            history,
        } = self;
        drop((store, history));
        for suffix in ["", "-wal", "-shm"] {
            let _ =
                std::fs::remove_file(dir.path().join(format!("playback-history.sqlite{suffix}")));
        }
        Self::open(dir)
    }

    fn manager(&self) -> BackupManager {
        BackupManager::new(
            self.dir.path().to_path_buf(),
            self.store.clone(),
            self.history.clone(),
        )
        .with_hooks(BackupHooks {
            headless: true,
            ..BackupHooks::default()
        })
    }

    fn backup(&self, archive: &Path) {
        let job = Arc::new(job());
        let sink = crate::RecordingEventSink::new();
        self.manager()
            .run_create(sink.as_ref(), "job", job.clone(), archive, false, false);
        let status = job.status.lock().unwrap().clone();
        assert_eq!(status.state, "complete", "{status:?}");
    }

    /// Restore everything in the archive and restart, as the app does.
    fn restore(self, archive: &Path, mode: RestoreMode) -> (Self, RestoreStateSummary) {
        let manager = self.manager();
        let preview = manager.inspect_path(archive).unwrap();
        let sink = crate::RecordingEventSink::new();
        manager
            .prepare_restore(
                sink.as_ref(),
                &job(),
                &preview.preview_id,
                &RestoreRequest {
                    mode,
                    component_ids: ALL.map(str::to_owned).to_vec(),
                    path_mappings: Vec::new(),
                },
            )
            .unwrap();
        let Self {
            dir,
            store,
            history,
        } = self;
        drop((manager, store, history));
        assert!(apply_pending_restore(dir.path()).unwrap());
        let profile = Self::open(dir);
        finalize_pending_restore(profile.dir.path()).unwrap();
        (profile, preview.summary)
    }

    fn library(&self) -> Connection {
        Connection::open(self.dir.path().join("burrata.sqlite")).unwrap()
    }

    fn play(&self, session: &str) {
        self.history
            .record(session, "fixture", &track(session), None)
            .unwrap();
    }

    fn entry_keys(&self) -> Vec<String> {
        let db = self.library();
        let mut stmt = db
            .prepare(
                "SELECT e.collection_id||'/'||COALESCE(m.entry_id,e.occurrence_id)
                 FROM playlist_ordered_entries e LEFT JOIN sync_entry_ids m
                 ON m.playlist_id=e.collection_id AND m.occurrence_id=e.occurrence_id
                 ORDER BY e.collection_id,e.position",
            )
            .unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }
}

fn job() -> JobRecord {
    JobRecord {
        cancel: Arc::new(AtomicBool::new(false)),
        status: Mutex::new(BackupJobStatus::new("job".into(), false)),
    }
}

fn track(id: &str) -> crate::models::Track {
    crate::models::Track {
        id: format!("fixture:{id}"),
        provider: "fixture".into(),
        provider_id: id.into(),
        artist: "Artist".into(),
        title: format!("Song {id}"),
        ..Default::default()
    }
}

fn categories() -> Vec<String> {
    ALL_CATEGORIES.iter().map(|c| c.to_string()).collect()
}

fn push(from: &Profile, to: &Profile) -> Vec<SyncOp> {
    from.store.sync_collect().unwrap();
    let (ops, _) = from
        .store
        .sync_ops_for(&to.store.sync_vv().unwrap(), &categories(), 100_000)
        .unwrap();
    to.store.sync_apply(&ops, &categories()).unwrap();
    ops
}

fn settle(a: &Profile, b: &Profile) {
    for _ in 0..3 {
        push(a, b);
        push(b, a);
    }
}

fn saf_asset(profile: &Profile, name: &str, locator: &str) -> crate::models::LocalAsset {
    let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(name));
    let path = format!("saf://f1/Album/{name}.flac");
    let asset = crate::models::LocalAsset {
        id: Uuid::new_v4().to_string(),
        recording_id: format!("local:{hash}"),
        path: path.clone(),
        hash: hash.clone(),
        source_codec: "flac".into(),
        final_codec: "flac".into(),
        source_bitrate: None,
        final_bitrate: None,
        sample_rate: None,
        channels: None,
        bit_depth: None,
        duration_seconds: None,
        size_bytes: Some(1),
        bitrate_origin: None,
        processing: "existing-local-file".into(),
        track: crate::models::Track {
            id: format!("local:{hash}"),
            provider: "local".into(),
            provider_id: hash,
            title: name.into(),
            artist: "Artist".into(),
            local_path: Some(path),
            ..Default::default()
        },
    };
    profile.store.save_asset(&asset).unwrap();
    profile
        .store
        .set_asset_locator(&AssetLocator {
            asset_id: asset.id.clone(),
            kind: "saf".into(),
            locator: locator.into(),
            label: format!("Music/Album/{name}.flac"),
        })
        .unwrap();
    asset
}

fn unrelated_archive(dir: &Path) -> PathBuf {
    let other = Profile::new();
    other.store.save_library_tracks(&[track("other")]).unwrap();
    let archive = dir.join("other.burrata-backup");
    other.backup(&archive);
    archive
}

// Finding 1.
#[test]
fn merge_keeps_the_files_of_a_granted_folder() {
    let files = tempfile::tempdir().unwrap();
    let phone = Profile::new();
    let asset = saf_asset(&phone, "song", "content://docs/song");
    let archive = unrelated_archive(files.path());
    let (phone, _) = phone.restore(&archive, RestoreMode::Merge);
    let kept = phone.store.get_asset_by_id(&asset.id).unwrap().unwrap();
    assert_eq!(kept.path, asset.path);
    assert_eq!(kept.track.local_path.as_deref(), Some(asset.path.as_str()));
    assert_eq!(
        phone
            .store
            .get_asset_locator(&asset.id)
            .unwrap()
            .unwrap()
            .locator,
        "content://docs/song"
    );
    assert!(phone.store.get_track("fixture:other").unwrap().is_some());
    // Merging the profile's own older backup must not lose it either.
    let own = files.path().join("own.burrata-backup");
    phone.backup(&own);
    let (phone, _) = phone.restore(&own, RestoreMode::Merge);
    assert_eq!(
        phone
            .store
            .get_asset_by_id(&asset.id)
            .unwrap()
            .unwrap()
            .path,
        asset.path
    );
}

#[test]
fn a_restore_keeps_what_was_set_up_on_this_device() {
    let files = tempfile::tempdir().unwrap();
    let archive = unrelated_archive(files.path());
    let song_file = "preferredAsset.fixture:mine";
    for mode in [RestoreMode::Merge, RestoreMode::Replace] {
        let merge = mode == RestoreMode::Merge;
        let device = Profile::new();
        device.store.save_library_tracks(&[track("mine")]).unwrap();
        let mut settings = device.store.settings().unwrap();
        settings.hide_library_duplicates = !settings.hide_library_duplicates;
        settings.artist_image_source_order.reverse();
        settings.flexible_matching_notice_pending = !settings.flexible_matching_notice_pending;
        device.store.save_settings(&settings).unwrap();
        let own = DEVICE_PREFERENCES.iter().copied().chain([
            "radioStationStreamUrls.v1",
            song_file,
            "libraryFiles.lastRelocateBatch",
            "libraryFiles.lastOrganizeBatch.v1",
            "libraryFiles.organizeEntry.v1.batch.asset",
            "radio_song_migrations.v1",
            "radio_song_migration_undos.v1",
        ]);
        for key in own.clone() {
            device
                .store
                .set_json_preference(key, &serde_json::json!({"of": key}))
                .unwrap();
        }
        let (device, _) = device.restore(&archive, mode);
        // No backup holds these, so there is nothing to replace them with.
        let after = device.store.settings().unwrap();
        assert_eq!(
            after.hide_library_duplicates,
            settings.hide_library_duplicates
        );
        assert_eq!(
            after.artist_image_source_order,
            settings.artist_image_source_order
        );
        assert_eq!(
            after.flexible_matching_notice_pending,
            settings.flexible_matching_notice_pending
        );
        for key in own {
            // Replacing the library also replaces its stations and songs.
            let kept = merge || DEVICE_PREFERENCES.contains(&key);
            assert_eq!(
                device.store.get_json_preference(key).unwrap(),
                kept.then(|| serde_json::json!({"of": key})),
                "{key}"
            );
        }
    }
}

#[test]
fn browser_sessions_and_restore_result_survive_the_database_swap() {
    use serde_json::json;
    let files = tempfile::tempdir().unwrap();
    let archive = unrelated_archive(files.path());
    for mode in [RestoreMode::Merge, RestoreMode::Replace] {
        let device = Profile::new();
        let id = "x".repeat(80);
        let rows = vec![
            (
                "clientSessions.v2".to_owned(),
                json!([{"deviceId":id,"session":{"position":42}}]),
            ),
            (
                format!("clientSessionQueue.v2.{id}"),
                json!([{"id":"fixture:mine"}]),
            ),
            ("automationUiControl".to_owned(), json!(true)),
            ("backupOwnedArchives.v1".to_owned(), json!([])),
        ];
        device.store.change_json_preferences(&rows, &[]).unwrap();
        device
            .store
            .set_json_preference("clientSessionQueue.v2.orphan", &json!([]))
            .unwrap();
        let (device, _) = device.restore(&archive, mode);
        for (key, value) in rows {
            assert_eq!(
                device.store.get_json_preference(&key).unwrap(),
                Some(value),
                "{key}"
            );
        }
        assert_eq!(
            device
                .store
                .get_json_preference("clientSessionQueue.v2.orphan")
                .unwrap(),
            None
        );
        let manager = device.manager();
        assert_eq!(
            manager.status("job").unwrap().message.as_deref(),
            Some("Restore finished.")
        );
        assert!(manager.status("different").is_err());

        let legacy = Profile::new();
        let sessions = json!([{"deviceId":"browser","session":{"queue":[{"id":"old"}]}}]);
        legacy
            .store
            .set_json_preference("clientSessions.v1", &sessions)
            .unwrap();
        let (legacy, _) = legacy.restore(&archive, mode);
        assert_eq!(
            legacy
                .store
                .get_json_preference("clientSessions.v1")
                .unwrap(),
            Some(sessions)
        );
    }
}

#[test]
fn damaged_archive_cannot_stage_a_restore() {
    let files = tempfile::tempdir().unwrap();
    let archive = unrelated_archive(files.path());
    let bytes = fs::read(&archive).unwrap();
    fs::write(&archive, &bytes[..bytes.len() / 2]).unwrap();
    let device = Profile::new();
    device.play("before");
    assert!(device.manager().inspect_path(&archive).is_err());
    assert!(!pending_restore_exists(device.dir.path()).unwrap());
    assert!(device.history.contains_session("before").unwrap());
}

// Finding 3.
#[test]
fn an_archive_holds_no_sync_state_document_locators_or_deleted_text() {
    let files = tempfile::tempdir().unwrap();
    let profile = Profile::new();
    let peer = Profile::new();
    saf_asset(&profile, "song", "content://marker-locator/song");
    let mut played = track("played");
    played.source_url = "https://cdn.example/marker-play-url".into();
    played.preview_url = Some("https://cdn.example/marker-play-preview".into());
    profile
        .history
        .record("session", "fixture", &played, None)
        .unwrap();
    let song = track("noted");
    profile
        .store
        .save_library_tracks(std::slice::from_ref(&song))
        .unwrap();
    let note = |key: &str, body: &str| {
        profile
            .store
            .set_note("artist", key, "A", body, None)
            .unwrap();
        settle(&profile, &peer);
    };
    note("name:a", "kept note");
    note("name:b", "marker-deleted-note");
    profile.store.delete_note("artist", "name:b").unwrap();
    settle(&profile, &peer);
    profile
        .library()
        .execute(
            "INSERT INTO sync_text_versions(domain,local_key,content) VALUES('note','artist|name:a','marker-old-version')",
            [],
        )
        .unwrap();
    profile
        .store
        .sync_peer_activate(
            "marker-peer-id",
            "marker-peer-name",
            &categories(),
            "initiator",
        )
        .unwrap();
    profile
        .store
        .sync_set_meta("marker-meta", "marker-route-10.0.0.9")
        .unwrap();
    let mut bookmarked = song.clone();
    bookmarked.local_path = Some("/marker-private-path/song.flac".into());
    profile
        .library()
        .execute(
            "INSERT INTO track_bookmarks(id,source_key,track_snapshot,position_seconds,name) VALUES('b1','fixture:noted',?1,1.0,'Drop')",
            [serde_json::to_string(&bookmarked).unwrap()],
        )
        .unwrap();
    let archive = files.path().join("own.burrata-backup");
    profile
        .store
        .set_json_preference(
            "clientSessions.v2",
            &serde_json::json!([{"deviceId":"marker-browser"}]),
        )
        .unwrap();
    profile
        .store
        .set_json_preference(
            "clientSessionQueue.v2.marker-browser",
            &serde_json::json!(["marker-queue"]),
        )
        .unwrap();
    profile.backup(&archive);

    let checked = inspect_archive(&archive, &AtomicBool::new(false), None).unwrap();
    for component in ALL {
        let bytes = fs::read(checked.component_path(component).unwrap()).unwrap();
        for marker in ["marker-", "content://", "saf://"] {
            assert!(
                !bytes
                    .windows(marker.len())
                    .any(|window| window == marker.as_bytes()),
                "{component} contains {marker}"
            );
        }
    }
    // What the backup is for still comes back on a new device.
    let (fresh, _) = Profile::new().restore(&archive, RestoreMode::Replace);
    assert!(fresh.history.contains_session("session").unwrap());
    let restored = fresh.store.get_note("artist", "name:a").unwrap().unwrap();
    assert_eq!(restored.body, "kept note");
    assert!(fresh.store.get_track("fixture:noted").unwrap().is_some());
    assert!(fresh.store.sync_peers().unwrap().is_empty());
    let bookmarks: i64 = fresh
        .library()
        .query_row("SELECT count(*) FROM track_bookmarks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bookmarks, 1);
}

// Finding 5.
#[test]
fn a_restored_playlist_keeps_its_shared_entry_identities() {
    let files = tempfile::tempdir().unwrap();
    let a = Profile::new();
    let b = Profile::new();
    let playlist = a.store.create_collection("Set").unwrap();
    a.store
        .replace_playlist_entries(&playlist.id, &[track("1"), track("2"), track("1")])
        .unwrap();
    settle(&a, &b);
    let shared = a.entry_keys();
    assert_eq!(shared.len(), 3);
    assert_eq!(b.entry_keys(), shared);
    let last: String = b
        .library()
        .query_row(
            "SELECT occurrence_id FROM playlist_ordered_entries WHERE collection_id=?1 AND position=2",
            [&playlist.id],
            |r| r.get(0),
        )
        .unwrap();
    b.store
        .set_note(
            "playlist_entry",
            &format!("{}/{last}", playlist.id),
            "Song 1",
            "second time",
            None,
        )
        .unwrap();
    settle(&a, &b);
    let archive = files.path().join("b.burrata-backup");
    b.backup(&archive);

    let (replaced, _) = Profile::new().restore(&archive, RestoreMode::Replace);
    assert_eq!(replaced.entry_keys(), shared);
    assert!(replaced.store.sync_peers().unwrap().is_empty());
    settle(&a, &replaced);
    settle(&replaced, &a);
    assert_eq!(a.entry_keys(), shared);
    assert_eq!(replaced.entry_keys(), shared);
    for profile in [&a, &replaced] {
        let notes: Vec<String> = {
            let db = profile.library();
            let mut stmt = db
                .prepare(
                    "SELECT n.body FROM notes n JOIN playlist_ordered_entries e
                     ON n.target_key=e.collection_id||'/'||e.occurrence_id AND e.position=2
                     WHERE n.target_kind='playlist_entry'",
                )
                .unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(notes, ["second time"]);
    }
    // Merged into a library that never had the playlist.
    let (merged, _) = Profile::new().restore(&archive, RestoreMode::Merge);
    assert_eq!(merged.entry_keys(), shared);
}

// Finding 8.
#[test]
fn merge_leaves_out_plays_that_were_deleted_for_good() {
    let files = tempfile::tempdir().unwrap();
    let a = Profile::new();
    let b = Profile::new();
    for session in ["kept", "deleted-elsewhere", "deleted-here"] {
        b.play(session);
    }
    settle(&a, &b);
    let archive = files.path().join("b.burrata-backup");
    b.backup(&archive);
    a.history.remove_entry("deleted-elsewhere").unwrap();
    settle(&a, &b);
    assert!(!b.history.contains_session("deleted-elsewhere").unwrap());
    // Deleted, but not collected into the change log yet.
    b.history.remove_entry("deleted-here").unwrap();
    let (b, summary) = b.restore(&archive, RestoreMode::Merge);
    let plays = |p: &Profile| {
        ["kept", "deleted-elsewhere", "deleted-here"]
            .map(|session| p.history.contains_session(session).unwrap())
    };
    assert_eq!(plays(&b), [true, false, false]);
    assert!(
        summary.warnings.iter().any(|w| w.starts_with("2 plays")),
        "{:?}",
        summary.warnings
    );
    settle(&a, &b);
    assert_eq!(plays(&a), [true, false, false]);
    assert_eq!(plays(&b), [true, false, false]);

    // A lost history file is not a deletion: the backup brings the plays back.
    let c = Profile::new();
    c.play("lost");
    c.store.sync_collect().unwrap();
    let archive = files.path().join("c.burrata-backup");
    c.backup(&archive);
    let c = c.lose_history();
    let (c, _) = c.restore(&archive, RestoreMode::Merge);
    assert!(c.history.contains_session("lost").unwrap());
}

#[test]
fn a_partly_recovered_history_deletes_nothing_on_healthy_devices() {
    let files = tempfile::tempdir().unwrap();
    let a = Profile::new();
    let b = Profile::new();
    let sessions = ["first", "second", "third", "fourth"];
    b.play("first");
    b.play("second");
    settle(&a, &b);
    let archive = files.path().join("b.burrata-backup");
    b.backup(&archive);
    b.play("third");
    b.play("fourth");
    settle(&a, &b);
    let b = b.lose_history();
    let (b, _) = b.restore(&archive, RestoreMode::Merge);
    for _ in 0..3 {
        settle(&a, &b);
    }
    for profile in [&a, &b] {
        assert!(sessions
            .iter()
            .all(|session| profile.history.contains_session(session).unwrap()));
        assert!(sessions.iter().all(|session| profile
            .store
            .sync_record(burrata_store::storage::device_sync::KIND_HISTORY, session)
            .unwrap()
            .is_some()));
    }
}

#[test]
fn a_merge_keeps_the_device_name_and_the_applied_snapshots() {
    let files = tempfile::tempdir().unwrap();
    let a = Profile::new();
    a.play("one");
    let name = serde_json::json!("Study desktop");
    a.store.set_json_preference("deviceName", &name).unwrap();
    let archive = files.path().join("a.burrata-backup");
    a.backup(&archive);
    let (a, first) = a.restore(&archive, RestoreMode::Merge);
    assert!(!first.already_applied);
    let (a, second) = a.restore(&archive, RestoreMode::Merge);
    assert!(second.already_applied);
    assert_eq!(
        a.store.get_json_preference("deviceName").unwrap(),
        Some(name)
    );
}

#[test]
fn a_merge_into_an_older_history_copy_leaves_out_deleted_plays() {
    let files = tempfile::tempdir().unwrap();
    let b = Profile::new();
    b.play("deleted");
    b.store.sync_collect().unwrap();
    let archive = files.path().join("b.burrata-backup");
    b.backup(&archive);
    b.history.remove_entry("deleted").unwrap();
    b.store.sync_collect().unwrap();
    // Put the file back to how it was before the deletion.
    let file = Connection::open(b.dir.path().join("playback-history.sqlite")).unwrap();
    file.execute_batch("DELETE FROM playback_history_deletions")
        .unwrap();
    file.execute(
        "INSERT INTO playback_history VALUES('deleted','2026-01-01T00:00:00Z','fixture',?1,NULL)",
        [serde_json::to_string(&track("deleted")).unwrap()],
    )
    .unwrap();
    drop(file);
    let (b, _) = b.restore(&archive, RestoreMode::Merge);
    assert!(!b.history.contains_session("deleted").unwrap());
}

#[test]
fn a_history_cleared_just_before_a_merge_stays_cleared() {
    let files = tempfile::tempdir().unwrap();
    let a = Profile::new();
    let b = Profile::new();
    b.play("one");
    b.play("two");
    settle(&a, &b);
    let archive = files.path().join("b.burrata-backup");
    b.backup(&archive);
    b.history.clear().unwrap();
    let (b, _) = b.restore(&archive, RestoreMode::Merge);
    settle(&a, &b);
    for profile in [&a, &b] {
        assert_eq!(profile.history.count().unwrap(), 0);
    }
}

// Finding 9.
#[test]
fn an_unrelated_merge_tells_other_devices_nothing_about_existing_records() {
    let files = tempfile::tempdir().unwrap();
    let a = Profile::new();
    let b = Profile::new();
    let song = track("matched");
    b.store
        .save_library_tracks(std::slice::from_ref(&song))
        .unwrap();
    b.store
        .save_verified_playback_source(
            &song.id,
            &"a".repeat(64),
            "youtube",
            "abcdefghijk",
            "https://www.youtube.com/watch?v=abcdefghijk",
        )
        .unwrap();
    // A station on the home network never enters a backup file.
    b.store
        .set_json_preference(
            "radioStations.v1",
            &serde_json::json!([{"id":"home","name":"Home","streamUrl":"http://192.168.1.9:8000/live","sourceUrl":""}]),
        )
        .unwrap();
    // Neither do links to playlist files and accounts.
    let playlist = b.store.create_collection("Mirrored").unwrap();
    b.store
        .set_json_preference(
            "playlistSync.v1",
            &serde_json::json!({"sources":{"/music/set.m3u":{"collectionId":playlist.id}},"mirrorHashes":{}}),
        )
        .unwrap();
    let mut played = song.clone();
    played.source_url = "https://example.com/watch?v=1".into();
    b.history.record("play", "fixture", &played, None).unwrap();
    settle(&a, &b);
    b.store.sync_collect().unwrap();
    assert_eq!(b.store.sync_collect().unwrap(), 0);

    let archive = unrelated_archive(files.path());
    let (b, _) = b.restore(&archive, RestoreMode::Merge);
    let sent = push(&b, &a);
    let about_existing: Vec<_> = sent
        .iter()
        .filter(|op| op.deleted || !op.key.contains("other"))
        .map(|op| (op.kind.as_str(), op.key.as_str(), op.deleted))
        .collect();
    assert!(about_existing.is_empty(), "{about_existing:?}");
    for profile in [&a, &b] {
        assert!(profile
            .store
            .verified_playback_source(&song.id, &"a".repeat(64), "youtube")
            .unwrap()
            .is_some());
    }
    // Writing playlist files still waits for a review, as after any restore.
    let state = b
        .store
        .get_json_preference("playlistSync.v1")
        .unwrap()
        .unwrap();
    assert_eq!(state["writesPaused"], true);
    assert!(state["sources"]["/music/set.m3u"].is_object());
}

// Backups made before findings 3 and 5 hold a sync state this version leaves out, and older ones have no such
// tables at all.
#[test]
fn a_backup_written_by_an_older_version_still_restores() {
    let a = Profile::new();
    let playlist = a.store.create_collection("Set").unwrap();
    a.store
        .replace_playlist_entries(&playlist.id, &[track("1"), track("2")])
        .unwrap();
    a.play("session");
    a.store.sync_collect().unwrap();
    a.store
        .sync_peer_activate("peer", "Peer", &categories(), "initiator")
        .unwrap();
    let entries = a.entry_keys();
    let files = tempfile::tempdir().unwrap();
    for drop_sync_tables in [false, true] {
        let library = files.path().join(format!("{drop_sync_tables}.sqlite"));
        let history = files.path().join(format!("{drop_sync_tables}-h.sqlite"));
        a.library()
            .execute("VACUUM INTO ?1", [library.to_str().unwrap()])
            .unwrap();
        Connection::open(a.dir.path().join("playback-history.sqlite"))
            .unwrap()
            .execute("VACUUM INTO ?1", [history.to_str().unwrap()])
            .unwrap();
        if drop_sync_tables {
            Connection::open(&library)
                .unwrap()
                .execute_batch(
                    "DROP TABLE sync_entry_ids; DROP TABLE sync_records; DROP TABLE sync_peers;
                     DROP TABLE asset_locators;",
                )
                .unwrap();
        }
        let fresh = tempfile::tempdir().unwrap();
        backup_state::reconstruct_staged(
            Some(&library),
            Some(&history),
            None,
            None,
            fresh.path(),
            &restore_options(
                &Uuid::new_v4().to_string(),
                RestoreMode::Replace,
                &["library".into(), "history".into()],
                Vec::new(),
            ),
        )
        .unwrap();
        let restored = Profile::open(fresh);
        assert_eq!(restored.entry_keys(), entries);
        assert!(restored.history.contains_session("session").unwrap());
        assert!(restored.store.sync_peers().unwrap().is_empty());
    }
}

#[test]
fn restoring_the_same_backup_again_keeps_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("same.burrata-backup");
    let profile = Profile::new();
    let checkpoint = |ids: &[&str]| {
        let tracks: Vec<_> = ids.iter().map(|id| track(id)).collect();
        let queue = serde_json::json!({"tracks":tracks,"entryIds":ids,"queueRevision":7});
        let session = serde_json::json!({"index":1,"currentEntryId":ids[1],"queueRevision":7,
            "position":12.5,"volume":0.4,"repeat":"off","shuffle":false,"finished":false});
        (queue, session)
    };
    let save = |profile: &Profile, ids: &[&str]| {
        let (queue, session) = checkpoint(ids);
        profile
            .store
            .save_playback_checkpoint_and_engine(
                Some(&queue),
                Some(&session),
                Some(&serde_json::json!("native")),
            )
            .unwrap();
    };
    let entries = |profile: &Profile| {
        profile
            .store
            .get_json_preference("nativePlaybackQueue.v1")
            .unwrap()
            .map(|queue| queue["entryIds"].clone())
    };
    save(&profile, &["fixture:one", "fixture:two"]);
    profile.backup(&archive);
    let (profile, _) = profile.restore(&archive, RestoreMode::Merge);
    assert_eq!(
        entries(&profile),
        Some(serde_json::json!(["fixture:one", "fixture:two"]))
    );

    // Nothing is imported the second time, so what is queued here now stays, paused.
    save(&profile, &["fixture:one", "fixture:two", "fixture:three"]);
    let (profile, _) = profile.restore(&archive, RestoreMode::Merge);
    assert_eq!(
        entries(&profile),
        Some(serde_json::json!([
            "fixture:one",
            "fixture:two",
            "fixture:three"
        ]))
    );
    let session = profile
        .store
        .get_json_preference("nativePlaybackSession.v1")
        .unwrap()
        .unwrap();
    assert_eq!(session["currentEntryId"], "fixture:two");
    assert_eq!(session["position"], 12.5);
}
