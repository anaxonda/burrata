use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const SIERRA: &str = "artist_5yaz7dbkrwdtjk87e7dbd7rvjc";
const GRATEFUL_DEAD: &str = "artist_3qmp7zjbg1rpebhtyfy43096vj";
const SPARSE: &str = include_str!("../../tests/fixtures/relisten/sparse-show.json");
const MULTI: &str = include_str!("../../tests/fixtures/relisten/multi-source-show.json");

fn artist_fixture(id: &str, slug: &str, musicbrainz_id: &str) -> Artist {
    artist(wire::Artist {
        id: id.to_owned(),
        name: Some(slug.to_owned()),
        slug: Some(slug.to_owned()),
        musicbrainz_id: Some(musicbrainz_id.to_owned()),
    })
    .unwrap()
}

#[test]
fn sparse_show_with_absent_location_labels_and_duration_is_usable() {
    let artist = artist_fixture(SIERRA, "sierra-hull", "");
    let details = show_details(serde_json::from_str(SPARSE).unwrap(), &artist).unwrap();
    assert_eq!(details.show.date.to_string(), "2017-05-27");
    assert_eq!(
        details.show.url,
        "https://relisten.net/sierra-hull/2017/05/27"
    );
    let venue = details.show.venue.as_ref().unwrap();
    assert_eq!(venue.name, "Music Hall");
    assert!(venue.location.is_none());
    assert_eq!(details.sources.len(), 1);
    assert_eq!(details.sources[0].name, "Recording");
    assert_eq!(details.sources[0].tracks[0].title, "Untitled track");
    assert_eq!(details.sources[0].tracks[0].duration_seconds, None);
    assert_eq!(details.sources[0].tracks[1].duration_seconds, Some(206.0));
    let result = serde_json::to_string(&details).unwrap();
    assert!(!result.contains("mp3_url") && !result.contains("example.invalid"));
}

#[test]
fn exact_concert_and_recordings_keep_distinct_ids_and_public_urls() {
    let artist = artist_fixture(
        GRATEFUL_DEAD,
        "grateful-dead",
        "6a53b4ea-8e66-4b56-9d4a-75a1fc3168d6",
    );
    assert!(artist.musicbrainz_id.is_some());
    let details = show_details(serde_json::from_str(MULTI).unwrap(), &artist).unwrap();
    assert_eq!(details.show.id, "show_0g9jbeawcz6sqvebcdadr9s070");
    assert_eq!(details.show.date.to_string(), "1977-05-08");
    assert_eq!(details.show.source_count, Some(2));
    assert_eq!(details.show.venue.as_ref().unwrap().name, "Barton Hall");
    assert_eq!(details.sources.len(), 2);
    assert_eq!(
        details.sources[1].url,
        "https://relisten.net/grateful-dead/1977/05/08?source=1jwg93xqj2ak6vjam3n3w9padx"
    );
    assert_ne!(details.sources[0].id, details.sources[1].id);
    assert_ne!(
        details.sources[0].tracks[0].id,
        details.sources[1].tracks[0].id
    );
    assert!(show_details(serde_json::from_str(SPARSE).unwrap(), &artist).is_none());
    let mut different_date: wire::ShowDetails = serde_json::from_str(MULTI).unwrap();
    different_date.show.display_date = Some("1977-05-09".to_owned());
    let details = show_details(different_date, &artist).unwrap();
    assert_eq!(details.show.date.to_string(), "1977-05-09");
    assert_eq!(
        details.show.url,
        "https://relisten.net/grateful-dead/1977/05/09"
    );
}

/// Which of the fixture's two tapes comes first, each given as (songs, songs without audio).
fn first_tape(shapes: [(usize, usize); 2], listed_backwards: bool) -> usize {
    let mut row: serde_json::Value = serde_json::from_str(MULTI).unwrap();
    let sources = row["sources"].as_array_mut().unwrap();
    let mut ids = Vec::new();
    for (source, (songs, silent)) in sources.iter_mut().zip(shapes) {
        ids.push(source["id"].as_str().unwrap().to_owned());
        let song = source["sets"][1]["tracks"][0].clone();
        let id = song["id"].as_str().unwrap();
        let tracks: Vec<_> = (0..songs)
            .map(|number| {
                let mut track = song.clone();
                track["id"] = format!("{}{number:02}", &id[..id.len() - 2]).into();
                track["playable"] = (number >= silent).into();
                track
            })
            .collect();
        source["sets"][1]["tracks"] = tracks.into();
    }
    if listed_backwards {
        sources.reverse();
    }
    let artist = artist_fixture(GRATEFUL_DEAD, "grateful-dead", "");
    let details = show_details(serde_json::from_value(row).unwrap(), &artist).unwrap();
    let json = serde_json::to_string(&details).unwrap().to_lowercase();
    assert!(!json.contains("rating") && !json.contains("soundboard"));
    ids.iter()
        .position(|id| *id == details.sources[0].id)
        .unwrap()
}

#[test]
fn a_complete_tape_comes_first_then_the_one_with_more_songs() {
    // Every song plays, even though the other tape has more that do.
    assert_eq!(first_tape([(9, 0), (11, 1)], false), 0);
    assert_eq!(first_tape([(11, 1), (9, 0)], false), 1);
    // Both complete: more songs.
    assert_eq!(first_tape([(9, 0), (10, 0)], false), 1);
    // A short fragment is not complete.
    assert_eq!(first_tape([(2, 0), (10, 1)], false), 1);
    // Alike: the same tape whichever way Relisten lists them.
    assert_eq!(first_tape([(10, 0), (10, 0)], false), 0);
    assert_eq!(first_tape([(10, 0), (10, 0)], true), 0);
}

#[test]
fn tapes_are_named_in_plain_words() {
    for (kind, taper, name) in [
        (
            Some("SBD"),
            Some("Miller"),
            "Mixing desk · recorded by Miller",
        ),
        (
            Some("AUD"),
            Some("Alison"),
            "Audience recording · recorded by Alison",
        ),
        (Some("Pre-FM"), None, "FM broadcast"),
        (Some("MTX"), None, "Mixing desk and audience"),
        (Some("Unknown"), None, ""),
        (None, None, ""),
    ] {
        assert_eq!(tape_name(kind, taper), name, "{kind:?}");
    }
    let tape = |name: &str| Source {
        id: String::new(),
        name: name.to_owned(),
        url: String::new(),
        tracks: vec![],
        flac_24_bit: false,
    };
    let names = |sources: Vec<Source>| {
        number_tapes(sources)
            .into_iter()
            .map(|source| source.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(vec![tape("")]), ["Recording"]);
    assert_eq!(
        names(vec![tape("Mixing desk"), tape(""), tape("Mixing desk")]),
        ["Mixing desk", "Recording 2", "Mixing desk (2)"]
    );
}

#[test]
fn partial_song_hits_count_shows_instead_of_tapes() {
    let artist = artist_fixture(GRATEFUL_DEAD, "grateful-dead", "");
    let details = Arc::new(show_details(serde_json::from_str(MULTI).unwrap(), &artist).unwrap());
    let (songs, truncated) = viewed_matches(&[details.clone(), details], "minglewood", 6);
    assert!(!truncated);
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0].performance_count, Some(1));
    assert_eq!(songs[0].shows.len(), 1);
    let sparse_index: Vec<wire::SongEntry> = serde_json::from_str("[]").unwrap();
    assert!(sparse_index.is_empty());
    assert_eq!(
        serde_json::to_value(SongCoverage::Unavailable).unwrap(),
        "unavailable"
    );
    assert_eq!(
        serde_json::to_value(SongCoverage::ViewedShows).unwrap(),
        "viewedShows"
    );
}

#[test]
fn unsafe_metadata_is_excluded_and_page_offsets_are_bounded() {
    for slug in [
        "../venue",
        "example.invalid",
        "artist?token=secret",
        "with spaces",
    ] {
        assert!(artist(wire::Artist {
            id: SIERRA.to_owned(),
            name: Some("Sierra Hull".to_owned()),
            slug: Some(slug.to_owned()),
            musicbrainz_id: None,
        })
        .is_none());
    }
    for value in [
        "1977-5-08",
        "1977-02-29",
        "1977-05-08T00:00:00Z",
        "0000-05-08",
    ] {
        assert!(calendar_date(value).is_none());
    }
    assert!(calendar_date("2000-02-29").is_some());
    assert!(parse_year_cursor("year_1977_10001").is_none());
    assert_eq!(parse_year_cursor("year_1977_50"), Some((1977, 50)));
    let rows = [1, 2, 3, 4];
    assert_eq!(page(rows.iter(), 0, 2), (vec![1, 2], Some(2)));
    assert_eq!(page(rows.iter(), 2, 2), (vec![3, 4], None));
}

#[tokio::test]
async fn repeated_public_requests_share_a_fill_and_capacity_is_bounded() {
    let cache = Cache::new(1, 30);
    let fills = AtomicUsize::new(0);
    let load = || async {
        fills.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        Ok(5)
    };
    let (left, right) = tokio::join!(cache.get("artist", load()), cache.get("artist", load()));
    assert!(Arc::ptr_eq(&left.unwrap(), &right.unwrap()));
    assert_eq!(fills.load(Ordering::SeqCst), 1);
    assert_eq!(*cache.get("show", async { Ok(12) }).await.unwrap(), 12);
    assert_eq!(*cache.get("artist", load()).await.unwrap(), 5);
    assert_eq!(fills.load(Ordering::SeqCst), 2);
}

#[test]
fn a_public_show_can_exist_without_a_tracklist() {
    let artist = artist_fixture(SIERRA, "sierra-hull", "");
    let mut row: wire::ShowDetails = serde_json::from_str(SPARSE).unwrap();
    row.sources = None;
    row.show.source_count = None;
    let details = show_details(row, &artist).unwrap();
    assert_eq!(details.show.date.to_string(), "2017-05-27");
    assert!(details.show.source_count.is_none());
    assert!(details.sources.is_empty());
}

#[test]
fn imported_song_metadata_keeps_its_reported_show_count() {
    let row: wire::SongEntry = serde_json::from_value(json!({
        "kind": "imported_song", "song": null, "imported_song": {
            "id": "imported_song_00000000000000000000000001",
            "artist_id": SIERRA, "name": "Example song", "setlist_show_count": 3,
        }
    }))
    .unwrap();
    let result = song(row.imported_song.unwrap(), SIERRA).unwrap();
    assert_eq!(result.performance_count, Some(3));
}

#[test]
fn a_song_identity_round_trips_and_rejects_anything_else() {
    let id = [
        "00000000000000000000000001",
        "00000000000000000000000002",
        "00000000000000000000000003",
        "00000000000000000000000004",
    ]
    .join(".");
    let identity = playback::Identity::parse(&id).unwrap();
    assert_eq!(identity.provider_id(), id);
    assert_eq!(identity.source_id, "source_00000000000000000000000003");
    for bad in [
        "",
        "a.b.c.d",
        &id[..80],
        &format!("{id}.extra"),
        &id.replace('.', "/"),
    ] {
        assert!(playback::Identity::parse(bad).is_none(), "{bad}");
    }
}

#[tokio::test]
async fn audio_addresses_stay_on_archive_org_through_every_redirect() {
    use playback::{follow, Audio, Hop, AUDIO_REFUSED, NO_AUDIO};
    let hop = |status: u16, location: Option<&'static str>| -> Hop {
        std::sync::Arc::new(move |url: url::Url| {
            Box::pin(async move {
                Ok(if url.host_str() == Some("archive.org") {
                    (status, location.map(str::to_owned))
                } else {
                    (200, None)
                })
            })
        })
    };
    let good = "https://archive.org/download/item/01.mp3";
    for bad in [
        "http://archive.org/download/item/01.mp3",
        "https://archive.org.example.invalid/download/item/01.mp3",
        "https://evilarchive.org/download/item/01.mp3",
        "https://127.0.0.1/download/item/01.mp3",
        "https://user@archive.org/download/item/01.mp3",
        "https://archive.org:8443/download/item/01.mp3",
        "https://archive.org/details/item",
    ] {
        assert_eq!(
            follow(bad, &hop(200, None)).await,
            Err(AUDIO_REFUSED),
            "{bad}"
        );
        assert!(!Audio::new(Some(bad.into()), None, true).is_playable());
    }
    for target in [
        "https://example.invalid/01.mp3",
        "http://ia801.us.archive.org/01.mp3",
        "https://10.0.0.1/01.mp3",
        "//localhost/01.mp3",
    ] {
        assert_eq!(
            follow(good, &hop(302, Some(target))).await,
            Err(AUDIO_REFUSED),
            "{target}"
        );
    }
    let moved = hop(302, Some("https://dn801.ca.archive.org/0/01.mp3"));
    assert_eq!(
        follow(good, &moved).await.unwrap().as_str(),
        "https://dn801.ca.archive.org/0/01.mp3"
    );
    assert_eq!(follow(good, &hop(404, None)).await, Err(NO_AUDIO));
    // A loop ends.
    assert_eq!(
        follow(good, &hop(302, Some(good))).await,
        Err(AUDIO_REFUSED)
    );
    assert!(!Audio::new(Some(good.into()), None, false).is_playable());
}

#[test]
fn artists_continue_page_by_page() {
    let rows = [1, 2, 3, 4, 5];
    assert_eq!(page(rows.iter(), 0, 2), (vec![1, 2], Some(2)));
    assert_eq!(page(rows.iter(), 4, 2), (vec![5], None));
}
