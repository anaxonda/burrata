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

/// The check looks at every saved file's location to notice changes (measured
/// 1 January 2027: 25 hundred steps with 100 files, 500 with 2,000). It may not
/// cost more than that per file, and may write nothing.
#[test]
fn an_idle_mirror_check_stays_within_its_budget() {
    let files = 500;
    let cost = pass_cost(files);
    println!("idle mirror check, {files} files: {cost} hundred steps");
    assert!(cost <= 140, "{cost} hundred steps with {files} files");
}
