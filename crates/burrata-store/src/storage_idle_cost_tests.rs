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
/// is idle. Nothing to do must cost next to nothing, and a batch reads only its
/// own listings, oldest first (1 January 2027: a batch of 50 with 500 files
/// cost 443 hundred steps when every waiting listing was read first).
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
    assert!(batch <= 250, "one batch cost {batch} hundred steps");
    let out_of_order: i64 = store
        .lock_connection()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM (SELECT search_text, ROW_NUMBER() OVER (ORDER BY rowid) place
                 FROM catalog_listings)
             WHERE (place<=50) != (search_text IS NOT NULL)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        out_of_order, 0,
        "the batch is the oldest 50 waiting listings"
    );
}
