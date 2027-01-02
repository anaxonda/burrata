//! With mirroring on, playlists are checked every minute at rest.
use super::*;
use crate::models::{LocalAsset, Track};

/// Mirrored playlist of ten songs in a library of `files` saved files.
fn pass_cost(files: usize) -> u64 {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage_open::open_store(&directory.path().join("library.sqlite")).unwrap();
    let history =
        crate::playback_history::PlaybackHistory::open(&directory.path().join("history.sqlite"))
            .unwrap();
    let mut tracks = Vec::new();
    for i in 0..files {
        let id = format!("song-{i:05}");
        let asset: LocalAsset = serde_json::from_value(serde_json::json!({
            "id": format!("asset-{i:05}"), "recordingId": "",
            "path": directory.path().join(format!("{id}.flac")), "hash": id,
            "sourceCodec": "flac", "finalCodec": "flac", "sourceBitrate": null,
            "finalBitrate": null, "durationSeconds": 200.0, "processing": "complete",
            "track": Track {
                id: format!("manual:{id}"),
                provider: "manual".into(),
                provider_id: id.clone(),
                title: format!("Title {i}"),
                artist: "Artist".into(),
                duration_seconds: Some(200.),
                ..Default::default()
            },
        }))
        .unwrap();
        store.save_asset(&asset).unwrap();
        if i < 10 {
            tracks.push(store.get_track(&format!("manual:{id}")).unwrap().unwrap());
        }
    }
    let playlist = store.create_collection("Mine").unwrap();
    store.add_to_collection(&playlist.id, &tracks).unwrap();
    let mut settings = store.settings().unwrap();
    settings.music_directory = directory
        .path()
        .join("Music")
        .to_string_lossy()
        .into_owned();
    settings.playlist_mirroring_enabled = true;
    let sync = || sync_playlists_with_history(&store, &settings, &history).unwrap();
    sync();
    sync(); // The first check after writing settles the receipts.
    let written = store.playlist_sync_generation().unwrap();
    let cost = store.steps_for_test(|| {
        sync();
    });
    assert_eq!(store.playlist_sync_generation().unwrap(), written);
    cost
}

/// At rest the check asks the database only whether anything changed
/// (1 January 2027: under one hundred steps; before, 125 hundred with 500
/// files, growing with the library). It may write nothing.
#[test]
fn an_idle_mirror_check_stays_within_its_budget() {
    let files = 500;
    let cost = pass_cost(files);
    println!("idle mirror check, {files} files: {cost} hundred steps");
    assert!(cost <= 2, "{cost} hundred steps with {files} files");
}

/// Two saved songs on disk, the first one in a mirrored playlist.
struct Mirrored {
    directory: tempfile::TempDir,
    store: Store,
    history: crate::playback_history::PlaybackHistory,
    settings: Settings,
    playlist: String,
}

impl Mirrored {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("library.sqlite");
        let store = crate::storage_open::open_store(&path).unwrap();
        let history = crate::playback_history::PlaybackHistory::open(
            &directory.path().join("history.sqlite"),
        )
        .unwrap();
        for name in ["listed", "other"] {
            let file = directory.path().join(format!("{name}.flac"));
            fs::write(&file, name).unwrap();
            let asset: LocalAsset = serde_json::from_value(serde_json::json!({
                "id": name, "recordingId": "", "path": file, "hash": name,
                "sourceCodec": "flac", "finalCodec": "flac", "sourceBitrate": null,
                "finalBitrate": null, "durationSeconds": 200.0, "processing": "complete",
                "track": Track {
                    id: format!("manual:{name}"),
                    provider: "manual".into(),
                    provider_id: name.into(),
                    title: name.into(),
                    artist: "Artist".into(),
                    duration_seconds: Some(200.),
                    ..Default::default()
                },
            }))
            .unwrap();
            store.save_asset(&asset).unwrap();
        }
        let playlist = store.create_collection("Mine").unwrap().id;
        let track = store.get_track("manual:listed").unwrap().unwrap();
        store.add_to_collection(&playlist, &[track]).unwrap();
        let mut settings = store.settings().unwrap();
        settings.music_directory = directory
            .path()
            .join("Music")
            .to_string_lossy()
            .into_owned();
        settings.playlist_mirroring_enabled = true;
        let mirrored = Self {
            directory,
            store,
            history,
            settings,
            playlist,
        };
        mirrored.sync();
        mirrored.sync();
        assert!(mirrored.is_at_rest());
        mirrored
    }

    fn sync(&self) {
        sync_playlists_with_history(&self.store, &self.settings, &self.history).unwrap();
    }

    /// Whether the next check finds nothing to do.
    fn is_at_rest(&self) -> bool {
        let noops = || self.store.playlist_incremental.lock().unwrap().noops;
        let before = noops();
        self.sync();
        noops() > before
    }

    /// The playlist's own mirror file, named by its id.
    fn mirror(&self) -> std::path::PathBuf {
        mirrors_dir(&self.settings)
            .unwrap()
            .join("Personal")
            .join(format!("{}.m3u8", self.playlist))
    }
}

#[test]
fn an_edit_from_outside_and_a_deleted_mirror_are_seen() {
    let mirrored = Mirrored::new();
    let mirror = mirrored.mirror();
    let body = fs::read_to_string(&mirror).unwrap();
    fs::write(
        &mirror,
        format!("{body}#EXTINF:1,Added\nhttps://example.invalid/a\n"),
    )
    .unwrap();
    assert!(!mirrored.is_at_rest());
    mirrored.sync();
    fs::remove_file(&mirror).unwrap();
    // Noticed; a deleted mirror stays away until the user resumes it.
    assert!(!mirrored.is_at_rest());
    assert!(!mirror.is_file());
}

#[test]
fn a_moved_song_of_a_playlist_is_seen_and_other_files_are_not_looked_at() {
    let mirrored = Mirrored::new();
    let at = |name: &str| mirrored.directory.path().join(name);
    fs::rename(at("other.flac"), at("other-moved.flac")).unwrap();
    assert!(mirrored.is_at_rest());
    fs::rename(at("listed.flac"), at("listed-moved.flac")).unwrap();
    assert!(!mirrored.is_at_rest());
}

#[test]
fn a_rename_by_a_second_process_reaches_the_mirror() {
    let mirrored = Mirrored::new();
    let second =
        crate::storage_open::open_store(&mirrored.directory.path().join("library.sqlite")).unwrap();
    second
        .rename_collection(&mirrored.playlist, "Renamed")
        .unwrap();
    mirrored.sync();
    let body = fs::read_to_string(mirrored.mirror()).unwrap();
    assert!(body.contains("Renamed"), "{body}");
}
