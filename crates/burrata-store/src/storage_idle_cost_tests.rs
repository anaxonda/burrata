//! Cost of work that runs by itself: it must not grow with the library.
use super::*;

/// `files` saved files, each with its listing.
fn library(files: usize) -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open_for_test(&directory.path().join("library.sqlite")).unwrap();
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
                artist: format!("Artist {}", i % 50),
                duration_seconds: Some(200.),
                ..Default::default()
            },
        }))
        .unwrap();
        store.save_asset(&asset).unwrap();
    }
    (directory, store)
}

/// After an upgrade, listings are brought up to date in batches while the app
/// is idle. Nothing to do must cost next to nothing. A batch still reads every
/// waiting listing to find its own (measured 1 January 2027: 207 hundred steps
/// for a batch of 50 with 100 files, 1,328 with 2,000): the budget keeps that
/// from getting worse.
#[test]
fn a_listing_backfill_batch_stays_within_its_budget() {
    let files = 500;
    let (_directory, store) = library(files);
    while store.backfill_sort_availability_batch(500).unwrap() != 0 {}
    let idle = store.steps_for_test(|| {
        assert_eq!(store.backfill_sort_availability_batch(50).unwrap(), 0);
    });
    store
        .lock_connection()
        .unwrap()
        .execute("UPDATE catalog_listings SET search_text=NULL", [])
        .unwrap();
    let batch = store.steps_for_test(|| {
        assert_eq!(store.backfill_sort_availability_batch(50).unwrap(), 50);
    });
    println!("{files} files, hundred steps: nothing to do {idle}, one batch of 50 {batch}");
    assert!(idle <= 2, "nothing to do cost {idle} hundred steps");
    assert!(batch <= 500, "one batch cost {batch} hundred steps");
}
