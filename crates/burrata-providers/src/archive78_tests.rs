//! Made-up answers shaped like archive.org's; no test reaches the network.
use super::*;
use std::sync::Mutex;

fn fixed(answer: Value, seen: Arc<Mutex<Vec<Url>>>) -> Fetch {
    Arc::new(move |url| {
        seen.lock().unwrap().push(url);
        let answer = answer.clone();
        Box::pin(async move { Ok(answer) })
    })
}

fn doc(identifier: &str, title: &str, matrix: &str) -> Value {
    json!({"identifier": identifier, "title": title, "creator": ["THE HARBOUR BAND", "Vale"],
        "description": format!("Performer: THE HARBOUR BAND Writer: Vale Fox Trot. Digitized at 78 revolutions per minute. Matrix number: {matrix} Catalog number: 12-A"),
        "publisher": "Lantern", "year": 1931})
}

#[tokio::test]
async fn a_search_gives_one_row_per_side_and_the_next_page() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let answer = json!({"response": {"numFound": 40, "docs": [
        doc("78_night-drive_gbia0000001a", "NIGHT DRIVE", "W1"),
        doc("78_night-drive_gbia0000002a", "NIGHT DRIVE", "W1"),
        doc("78_low-tide_gbia0000001b", "LOW TIDE", "W2"),
        json!({"identifier": "../etc", "title": "Bad"}),
    ]}});
    let (rows, next) = search(
        &fixed(answer, seen.clone()),
        "night OR \"drive\") :",
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(next.as_deref(), Some("2"));
    assert_eq!(rows.len(), 2);
    let first = &rows[0];
    assert_eq!(first.id, "archive78:78_night-drive_gbia0000001a");
    assert_eq!(first.title, "Night Drive");
    assert_eq!(first.artist, "The Harbour Band");
    assert_eq!(first.album.as_deref(), Some("Lantern 12-A"));
    assert_eq!(first.release_date.as_deref(), Some("1931"));
    assert_eq!(first.track_number, Some(1));
    assert_eq!(first.provenance["record"]["composer"], "Vale");
    assert_eq!(first.provenance["explicitSourceLock"], true);
    let url = seen.lock().unwrap()[0].clone();
    let query = url.query_pairs().find(|(key, _)| key == "q").unwrap().1;
    assert_eq!(
        query,
        "collection:georgeblood AND NOT access-restricted-item:true AND (night AND or AND drive)"
    );
}

#[tokio::test]
async fn an_empty_query_asks_nothing() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (rows, next) = search(&fixed(json!({}), seen.clone()), " -- ", None, 10)
        .await
        .unwrap();
    assert!(rows.is_empty() && next.is_none());
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_side_plays_its_chosen_transfer_from_archive_org() {
    let item = json!({"metadata": {"collection": ["78rpm", "georgeblood"]}, "files": [
        {"name": "_78_x_01.mp3", "format": "VBR MP3", "length": "10"},
        {"name": "NIGHT DRIVE - BAND.flac", "format": "24bit Flac", "length": "246.9"},
        {"name": "NIGHT DRIVE - BAND.mp3", "format": "VBR MP3", "length": "04:06"},
    ]});
    let hop: Hop = Arc::new(|_| Box::pin(async { Ok((200, None)) }));
    let fetch = fixed(item, Arc::default());
    let mp3 = audio(&fetch, &hop, "78_night-drive_gbia0000001a", false)
        .await
        .unwrap();
    assert_eq!(
        mp3.url.as_str(),
        "https://archive.org/download/78_night-drive_gbia0000001a/NIGHT%20DRIVE%20-%20BAND.mp3"
    );
    assert_eq!((mp3.codec, mp3.duration_seconds), ("mp3", Some(246.0)));
    let flac = audio(&fetch, &hop, "78_night-drive_gbia0000001a", true)
        .await
        .unwrap();
    assert_eq!(flac.codec, "flac");
    // A redirect away from archive.org is refused.
    let away: Hop =
        Arc::new(|_| Box::pin(async { Ok((302, Some("https://example.com/a.mp3".to_owned()))) }));
    assert!(audio(&fetch, &away, "78_night-drive_gbia0000001a", false)
        .await
        .is_err());
}

#[tokio::test]
async fn a_restricted_or_foreign_item_does_not_play() {
    let hop: Hop = Arc::new(|_| Box::pin(async { Ok((200, None)) }));
    for item in [
        json!({"metadata": {"collection": "other"}, "files": []}),
        json!({"metadata": {"collection": "georgeblood", "access-restricted-item": "true"}, "files": []}),
    ] {
        let result = audio(&fixed(item, Arc::default()), &hop, "78_a_gbia1a", false).await;
        assert_eq!(result.err(), Some(GONE));
    }
}

fn side(identifier: &str, title: &str, matrix: &str) -> Value {
    let mut item = doc(identifier, title, matrix);
    item["collection"] = json!(["georgeblood"]);
    item
}

async fn record_of(own: Value, found: Vec<Value>) -> Vec<String> {
    let fetch: Fetch = Arc::new(move |url| {
        let answer = if url.path().starts_with("/metadata/") {
            json!({"metadata": own.clone(),
                "files": [{"name": "NIGHT DRIVE.mp3", "format": "VBR MP3", "length": "03:05"}]})
        } else {
            json!({"response": {"docs": found.clone()}})
        };
        Box::pin(async move { Ok(answer) })
    });
    let tracks = record(&fetch, "78_night-drive_gbia0000007b").await.unwrap();
    for track in &tracks {
        let opened = track.id.ends_with("0000007b");
        assert_eq!(track.duration_seconds, opened.then_some(185.0));
    }
    tracks.into_iter().map(|track| track.title).collect()
}

#[tokio::test]
async fn a_record_has_its_other_side_only_when_there_is_no_doubt() {
    let own = side("78_night-drive_gbia0000007b", "Night Drive", "W2");
    // The other letter of the same disc, ahead of another song with that number.
    let sure = vec![
        side("78_high-noon_gbia0000009a", "High Noon", "W9"),
        side("78_low-tide_gbia0000007a", "Low Tide", "W1"),
        own.clone(),
    ];
    assert_eq!(
        record_of(own.clone(), sure).await,
        ["Low Tide", "Night Drive"]
    );
    // Two transfers of one song are still that song.
    let copies = vec![
        side("78_low-tide_gbia0000001a", "Low Tide", "W1"),
        side("78_low-tide_gbia0000002a", "Low Tide", "W1"),
    ];
    assert_eq!(
        record_of(own.clone(), copies).await,
        ["Low Tide", "Night Drive"]
    );
    // Two songs claim the other side: a one-song record.
    let doubtful = vec![
        side("78_low-tide_gbia0000001a", "Low Tide", "W1"),
        side("78_high-noon_gbia0000002a", "High Noon", "W9"),
    ];
    assert_eq!(record_of(own.clone(), doubtful).await, ["Night Drive"]);
}

#[test]
fn a_record_side_is_saved_only_from_itself() {
    use crate::relisten::download::{candidate, own_source};
    let answer = json!({"response": {"docs": [doc("78_a_gbia1a", "NIGHT DRIVE", "W1")]}});
    let track = tracks(&answer).remove(0);
    let own = candidate(&track);
    assert!(own_source(&track.provider) && !own_source("youtube"));
    assert_eq!(
        (own.provider.as_str(), own.id.as_str()),
        (PROVIDER, track.id.as_str())
    );
    assert_eq!(own.url, "https://archive.org/details/78_a_gbia1a");
    assert_eq!(
        track.artwork_url.as_deref(),
        Some("https://archive.org/services/img/78_a_gbia1a")
    );
    assert_ne!(track.provenance["downloadable"], false);
}
