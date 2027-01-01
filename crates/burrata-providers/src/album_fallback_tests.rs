use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) fn song(id: &str, title: &str, seconds: f64) -> Track {
    Track {
        id: id.into(),
        title: title.into(),
        artist: "The Fixtures".into(),
        album: Some("Umbrella Weather".into()),
        provider: "deezer".into(),
        duration_seconds: Some(seconds),
        ..Track::default()
    }
}

pub(crate) fn source(kind: &str, id: &str, songs: &[(usize, bool)]) -> AlbumSource {
    AlbumSource {
        kind: kind.into(),
        id: id.into(),
        title: "Whole album".into(),
        owner: None,
        songs: songs
            .iter()
            .map(|&(song, sure)| SongSource {
                song,
                sure,
                aligned_occurrence: None,
                video_id: format!("{id}{song:04}"),
                video_title: "A video".into(),
                video_owner: None,
                video_seconds: Some(900.0),
                section: (kind == "video").then_some((200.0, 400.0)),
            })
            .collect(),
    }
}

pub(crate) fn store(sources: Vec<AlbumSource>) -> (tempfile::TempDir, Arc<Store>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::test_support::open_store(&dir.path().join("s.sqlite")).unwrap());
    let album = Album {
        title: "Umbrella Weather".into(),
        artist: "The Fixtures".into(),
        songs: vec![
            ("mb:1".into(), "Low Tide".into(), Some(214.0)),
            ("mb:2".into(), "Nine Lamps".into(), Some(305.0)),
        ],
        sources,
        incomplete: false,
    };
    let key = found_key(&store, &song("", "", 0.0)).unwrap();
    store
        .set_provider_cache(CACHE, &key, &json!(album), 60)
        .unwrap();
    (dir, store)
}

fn used(store: &Store, track: &Track) -> Option<String> {
    chosen_source(store, track).map(|(source, _)| source.id)
}

struct Counting(AtomicUsize);
impl AlbumLookup for Counting {
    fn album_of(&self, _: Track) -> BoxFuture<'static, Result<Option<AlbumFacts>, String>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    }
}

#[test]
fn only_a_certain_source_plays_and_the_user_decides_otherwise() {
    let (_dir, store) = store(vec![
        source("playlist", "unsure-list", &[(0, false), (1, false)]),
        source("video", "whole-album", &[(1, true)]),
    ]);
    let (first, second) = (
        song("dz:1", "Low Tide", 215.0),
        song("dz:2", "Nine Lamps", 304.0),
    );
    assert_eq!(used(&store, &first), None);
    assert!(unsure(&store, &first) && !unsure(&store, &second));
    assert_eq!(used(&store, &second).unwrap(), "whole-album");

    // Counts for every song of the album, and can be taken back.
    decide(&store, &first, "unsure-list", "choose").unwrap();
    assert_eq!(used(&store, &first).unwrap(), "unsure-list");
    assert_eq!(used(&store, &second).unwrap(), "unsure-list");
    decide(&store, &second, "unsure-list", "refuse").unwrap();
    assert_eq!(used(&store, &first), None);
    assert!(!unsure(&store, &first));
    assert_eq!(used(&store, &second).unwrap(), "whole-album");
    decide(&store, &second, "unsure-list", "clear").unwrap();
    assert!(unsure(&store, &first));
    assert!(decide(&store, &first, "never-seen", "choose").is_err());
}

#[test]
fn a_song_has_to_be_on_the_album() {
    let (_dir, store) = store(vec![source("playlist", "list-000000", &[(0, true)])]);
    assert!(used(&store, &song("mb:1", "Any title", 1.0)).is_some());
    for other in [
        song("dz:1", "Low Tide", 240.0),
        song("dz:1", "Low Tide (Live)", 214.0),
        song("dz:1", "High Tide", 214.0),
    ] {
        assert_eq!(used(&store, &other), None, "{}", other.title);
    }
}

#[tokio::test]
async fn the_ordinary_rules_go_first_and_an_album_is_looked_up_once() {
    let (_dir, store) = store(vec![source("playlist", "abcdefg", &[(0, true)])]);
    let lookup = Arc::new(Counting(AtomicUsize::new(0)));
    let wait = Duration::from_secs(20);
    let known = song("dz:first", "Low Tide", 214.0);
    assert!(remembered(&store, &known).is_none());
    let found = find(&store, lookup.clone(), &known, wait).await.unwrap();
    assert_eq!(found.id, "youtube:abcdefg0000");
    assert_eq!(remembered(&store, &known).unwrap().id, found.id);
    assert!(is_source_of(&store, &known, &found));
    assert_eq!(lookup.0.load(Ordering::SeqCst), 0);

    let mut other = song("dz:other", "Low Tide", 214.0);
    other.album = Some("Another album".into());
    for _ in 0..2 {
        assert!(find(&store, lookup.clone(), &other, wait).await.is_none());
    }
    assert_eq!(lookup.0.load(Ordering::SeqCst), 1);
    assert!(!refused("Playback startup timed out"));
}

#[tokio::test]
async fn a_failure_says_when_only_the_user_can_tell() {
    let (_dir, store) = store(vec![source("playlist", "abcdefg", &[(0, false)])]);
    let lookup = Arc::new(Counting(AtomicUsize::new(0)));
    let track = song("dz:left-to-the-user", "Low Tide", 214.0);
    let wait = Duration::from_secs(20);
    assert!(find(&store, lookup.clone(), &track, wait).await.is_none());
    assert!(left_to_the_user(&track.id));
    decide(&store, &track, "abcdefg", "choose").unwrap();
    assert!(find(&store, lookup, &track, wait).await.is_some());
    assert!(!left_to_the_user(&track.id));
}

#[test]
fn a_part_of_a_video_is_a_range_and_the_song_stays_itself() {
    let whole = source("video", "whole-a", &[(1, true)]);
    let playing = candidate(&whole, &whole.songs[0]);
    let part = section_range(Some(&playing), None).unwrap();
    assert_eq!((part.start_time, part.end_time), (200.0, 400.0));
    // A fresh address of the same video says nothing about parts.
    let refreshed = Candidate {
        source_metadata: None,
        ..playing.clone()
    };
    assert_eq!(
        section_range(Some(&refreshed), Some(part.clone())),
        Some(part.clone())
    );
    let other = Candidate {
        id: "youtube:other".into(),
        ..Candidate::default()
    };
    assert_eq!(section_range(Some(&other), Some(part.clone())), None);
    let list = source("playlist", "list-00", &[(1, true)]);
    assert_eq!(
        section_range(Some(&candidate(&list, &list.songs[0])), None),
        None
    );

    let mut track = song("dz:1", "Nine Lamps", 305.0);
    track.playback_range = Some(part.clone());
    assert!(take_section(&mut track).is_some() && track.playback_range.is_none());
    track.playback_range = Some(PlaybackRange {
        chapter_id: "chapter-1".into(),
        ..part
    });
    assert!(take_section(&mut track).is_none());
}

#[test]
fn a_playlist_gives_the_videos_of_the_songs() {
    let rows = [
        ("Low Tide", 214.0),
        ("Glass Harbour", 187.0),
        ("Nine Lamps", 305.0),
        ("Orchard", 143.0),
        ("The Long Field", 412.0),
    ];
    let songs: Vec<AlbumSong> = rows
        .iter()
        .map(|(title, seconds)| AlbumSong {
            title: (*title).into(),
            seconds: Some(*seconds),
        })
        .collect();
    let videos: Vec<Track> = rows
        .iter()
        .enumerate()
        .map(|(i, (title, seconds))| Track {
            provider_id: format!("video-{i:05}"),
            ..song("", title, *seconds)
        })
        .collect();
    let names = Names {
        artists: vec!["The Fixtures".into()],
        albums: vec!["Umbrella Weather".into()],
    };
    let text = PlaylistText {
        title: "The Fixtures - Umbrella Weather".into(),
        owner: "Somebody".into(),
    };
    let settings = crate::models::Settings::default();
    let (_, found) =
        playlist_source("list", &text, &videos, &names, &songs, &videos, &settings).unwrap();
    assert_eq!(found.songs.len(), 5);
    assert!(found.songs.iter().all(|song| song.sure));
    assert_eq!(found.songs[4].video_id, "video-00004");
}

/// Marks `track` as refused by the ordinary rules so many hours ago.
pub(crate) fn note_refused(store: &Store, track: &Track, hours: i64) {
    let refusal = Refusal {
        checked: chrono::Utc::now().timestamp() - hours * 3600,
    };
    store
        .set_provider_cache(CACHE, &refused_key(track), &json!(refusal), 60)
        .unwrap();
}

#[test]
fn a_decision_is_no_cache_and_travels_in_a_backup() {
    let (_dir, store) = store(vec![source("playlist", "abcdefg", &[(0, true)])]);
    let track = song("dz:1", "Low Tide", 214.0);
    let (list, first) = chosen_source(&store, &track).unwrap();
    let playing = candidate(&list, &first);
    assert!(crate::radio_song::is_playback_only(&playing));
    assert!(still_used(&store, &track, &playing));
    decide(&store, &track, "abcdefg", "refuse").unwrap();
    // At once, whoever still holds the candidate.
    assert!(!still_used(&store, &track, &playing));
    // Nor may the rules or the AI take that video for this song.
    assert_eq!(refused_videos(&store, &track), ["youtube:abcdefg0000"]);
    store.prune_provider_cache(0).unwrap();
    assert!(known_album(&store, &track).is_none());
    assert_eq!(decided(&store, &track).refused, ["abcdefg"]);

    assert_eq!(refused_videos(&store, &track), ["youtube:abcdefg0000"]);
    assert!(refused_videos(&store, &song("dz:2", "Nine Lamps", 305.0)).is_empty());
    let saved = store.get_json_preference(DECISIONS).unwrap().unwrap();
    assert_eq!(clean_decisions(saved.clone()), Some(saved.clone()));
    let mut foreign = saved.clone();
    foreign["other"] = json!({"chosen": "abc"});
    let key = album_key(&track).unwrap();
    foreign[&key]["recordings"]["abcdefg"][0]["video"] = json!("bad/video");
    assert!(clean_decisions(foreign.clone()).unwrap()[&key]
        .get("recordings")
        .is_none());
    foreign["album:x|y"] = json!({"chosen": "https://a.example/", "refused": ["ok_id", "a b"]});
    let clean = clean_decisions(foreign).unwrap();
    assert!(clean.get("other").is_none());
    assert_eq!(
        clean["album:x|y"],
        json!({"chosen": null, "refused": ["ok_id"]})
    );
    // Taken back, nothing is left.
    decide(&store, &track, "abcdefg", "clear").unwrap();
    assert_eq!(
        store.get_json_preference(DECISIONS).unwrap(),
        Some(json!({}))
    );
}

#[test]
fn a_refreshed_address_keeps_the_mark() {
    let (_dir, store) = store(vec![source("video", "whole-a", &[(0, true)])]);
    let track = song("dz:1", "Low Tide", 214.0);
    let (whole, part) = chosen_source(&store, &track).unwrap();
    let playing = candidate(&whole, &part);
    // Read again, the video only says what it is itself.
    let mut fresh = Candidate {
        source_metadata: Some(json!({"channel": "Somebody"})),
        ..playing.clone()
    };
    for known in [playing.clone(), fresh.clone()] {
        let source = marked(&store, &track, &known).unwrap();
        let mut again = fresh.clone();
        mark(Some(&mut again), &source);
        assert!(is_album_match(&again) && crate::radio_song::is_playback_only(&again));
        assert_eq!(
            again.source_metadata.as_ref().unwrap()["channel"],
            "Somebody"
        );
        assert_eq!(section_range(Some(&again), None).unwrap().start_time, 200.0);
    }
    fresh.id = "youtube:another".into();
    assert!(marked(&store, &track, &fresh).is_none());
}

#[test]
fn the_ordinary_search_gets_another_chance_once_a_day() {
    let (_dir, store) = store(vec![source("playlist", "abcdefg", &[(0, true)])]);
    let track = song("dz:1", "Low Tide", 214.0);
    assert!(!take_daily_check(&store, &track));
    note_refused(&store, &track, 23);
    assert!(!take_daily_check(&store, &track));
    note_refused(&store, &track, 25);
    assert!(take_daily_check(&store, &track));
    assert!(!take_daily_check(&store, &track));
    assert!(remembered(&store, &track).is_some());
}

struct Failing(AtomicUsize);
impl AlbumLookup for Failing {
    fn album_of(&self, _: Track) -> BoxFuture<'static, Result<Option<AlbumFacts>, String>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Err("HTTP 429".into())
        })
    }
}

#[tokio::test]
async fn songs_of_one_album_share_a_failed_look_and_wait_before_the_next() {
    let (_dir, store) = store(Vec::new());
    let lookup = Arc::new(Failing(AtomicUsize::new(0)));
    let wait = Duration::from_secs(20);
    let of = |id: &str| {
        let mut track = song(id, "Low Tide", 214.0);
        track.album = Some("Refused album".into());
        track
    };
    let (a, b, c) = (of("dz:a"), of("dz:b"), of("dz:c"));
    let found = tokio::join!(
        find(&store, lookup.clone(), &a, wait),
        find(&store, lookup.clone(), &b, wait),
        find(&store, lookup.clone(), &c, wait),
    );
    assert!(found.0.is_none() && found.1.is_none() && found.2.is_none());
    assert!(find(&store, lookup.clone(), &a, wait).await.is_none());
    assert_eq!(lookup.0.load(Ordering::SeqCst), 1);
    // The user may ask again.
    assert!(look(&store, lookup.clone(), &a, true).await.is_err());
    assert_eq!(lookup.0.load(Ordering::SeqCst), 2);
}

/// Answers only when two albums are looked for at the same time.
struct Waiting(Arc<tokio::sync::Barrier>);
impl AlbumLookup for Waiting {
    fn album_of(&self, _: Track) -> BoxFuture<'static, Result<Option<AlbumFacts>, String>> {
        let both = self.0.clone();
        Box::pin(async move {
            both.wait().await;
            Ok(None)
        })
    }
}

#[tokio::test]
async fn unrelated_albums_do_not_wait_for_each_other() {
    let (_dir, store) = store(Vec::new());
    let lookup = Arc::new(Waiting(Arc::new(tokio::sync::Barrier::new(2))));
    let (mut a, mut b) = (song("a", "A", 100.0), song("b", "B", 100.0));
    a.album = Some("First".into());
    b.album = Some("Second".into());
    let both = async {
        tokio::join!(
            look(&store, lookup.clone(), &a, false),
            look(&store, lookup.clone(), &b, false),
        )
    };
    let (first, second) = tokio::time::timeout(Duration::from_secs(10), both)
        .await
        .expect("one album waits for the other");
    assert!(first.is_ok() && second.is_ok());
}

#[tokio::test]
async fn empty_pages_end_the_reading_too() {
    let mut pages = 0;
    let (text, videos) = read_pages(|cursor| {
        assert_eq!(cursor.is_none(), pages == 0);
        pages += 1;
        async {
            serde_json::from_value(json!({
                "provider": "youtube", "playlistId": "list", "url": "", "title": "Whole album",
                "ownerId": null, "ownerName": null, "ownerUrl": null, "visibility": null,
                "accountId": null, "canEdit": false, "tracks": [], "nextCursor": "public:50",
                "total": null, "complete": false,
            }))
            .map_err(|error| error.to_string())
        }
    })
    .await
    .unwrap();
    assert_eq!(
        (pages, text.title.as_str(), videos.len()),
        (MAX_PAGES, "Whole album", 0)
    );
}

/// One "Not the right song" for both: it takes the album's source, or only the AI's choice.
#[test]
fn not_the_right_song_refuses_what_really_plays() {
    use crate::playback_sources::ai_match::reject;
    let (_dir, store) = store(vec![source("playlist", "abcdefg", &[(0, true)])]);
    let mut track = song("deezer:1", "Low Tide", 214.0);
    track.provider_id = "1".into();
    store.save_track(&track).unwrap();
    let video = "youtube:abcdefg0000";
    store
        .remember_ai_match(&track.id, video, &json!({"id": video}))
        .unwrap();
    reject(&store, &track.id, video).unwrap();
    assert!(decided(&store, &track).refused.is_empty());
    reject(&store, &track.id, video).unwrap();
    assert_eq!(decided(&store, &track).refused, ["abcdefg"]);
    assert!(chosen_source(&store, &track).is_none());
}

#[test]
fn bilingual_album_requires_two_independent_neighbors_in_the_source_edition() {
    let artist = "Le Choeur des Enfants du Theatre de Nantes";
    let tracks = [
        ("Summer Tide", 212.),
        ("Glass Harbour", 186.),
        ("The Lanterns of the Harbor", 153.),
        ("Orchard Road", 303.),
        ("Evening Star", 271.),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (title, secs))| Track {
        provider_id: format!("{i}"),
        artist: artist.into(),
        track_number: Some(i as u32 + 1),
        recording_date: Some("1978".into()),
        ..song(&format!("deezer:{i}"), title, secs)
    })
    .collect::<Vec<_>>();
    let mut videos = tracks
        .iter()
        .enumerate()
        .map(|(i, track)| Track {
            provider_id: format!("video-{i:05}"),
            title: format!("{artist} - {}", track.title),
            artist: "Archive".into(),
            duration_seconds: track.duration_seconds,
            provenance: json!({"position":i+1,"positionScope":"playlist","artistSource":"uploader"}),
            ..Track::default()
        })
        .collect::<Vec<_>>();
    videos[2].duration_seconds = Some(152.);
    videos[2].title =
        "Les lampes du port: Le Chœur des Enfants du Théâtre Nantes, 1978 (Lanterns of the Harbor)"
            .into();
    let names = Names {
        artists: vec![artist.into()],
        albums: vec!["Umbrella Weather".into()],
    };
    let align = |rows: &[Track], title: &str| {
        let text = PlaylistText {
            title: title.into(),
            owner: String::new(),
        };
        playlist_source(
            "test-list",
            &text,
            rows,
            &names,
            &songs_of(&tracks),
            &tracks,
            &Default::default(),
        )
        .unwrap()
        .1
    };
    let certain = |rows: &[Track], title: &str| {
        align(rows, title)
            .songs
            .iter()
            .any(|entry| entry.song == 2 && entry.sure)
    };
    let heading = "Umbrella Weather";
    assert!(certain(&videos, heading));
    let mut reverse = videos.clone();
    reverse.reverse();
    for (i, video) in reverse.iter_mut().enumerate() {
        video.provenance["position"] = json!(i + 1);
    }
    assert!(certain(&reverse, heading));
    assert!(!certain(&videos, "Umbrella Weather Deluxe"));
    let mut bare = videos.clone();
    bare[2].provenance["channelName"] = json!(artist);
    for i in [1, 3] {
        bare[i].title = tracks[i].title.clone();
    }
    assert!(certain(&bare, heading));
    for i in [1, 3] {
        bare[i]
            .provenance
            .as_object_mut()
            .unwrap()
            .remove("artistSource");
        bare[i].artist = format!("Different Performer {i}");
    }
    assert!(!certain(&bare, heading));
    let mut gap = videos.clone();
    gap[3].provenance["position"] = json!(5);
    assert!(!certain(&gap, heading));
    let mut mixed = videos.clone();
    mixed[3].provenance["positionScope"] = json!("queue");
    assert!(!certain(&mixed, heading));
    let mut different = videos.clone();
    different[3].title = format!("{artist} - Unrelated Song");
    assert!(!certain(&different, heading));
    assert!(!align(&different, heading)
        .songs
        .iter()
        .any(|row| row.song == 3 && row.sure));
    let mut repeated = videos.clone();
    repeated[3].provider_id = repeated[1].provider_id.clone();
    assert!(!certain(&repeated, heading));
    for (from, to) in [
        ("Lanterns of the Harbor", "Song of the Morning"),
        ("1978", "1988"),
        ("Nantes", "Nancy"),
        ("Les lampes", "Live"),
    ] {
        let mut wrong = videos.clone();
        wrong[2].title = videos[2].title.replace(from, to);
        assert!(!certain(&wrong, heading), "{to}");
    }
    let source = align(&videos, heading);
    let album = Album {
        title: heading.into(),
        artist: artist.into(),
        songs: tracks
            .iter()
            .map(|s| (s.id.clone(), s.title.clone(), s.duration_seconds))
            .collect(),
        sources: vec![source],
        incomplete: false,
    };
    let (_dir, store) = store(vec![]);
    let track = &tracks[2];
    store
        .set_provider_cache(CACHE, &found_key(&store, track).unwrap(), &json!(album), 60)
        .unwrap();
    assert!(used(&store, track).is_some());
    let mut reissue = track.clone();
    reissue.release_date = Some("2017-01-01".into());
    assert!(used(&store, &reissue).is_none());
    decide(&store, track, "test-list", "refuse").unwrap();
    assert!(used(&store, track).is_none());
}

#[tokio::test]
async fn album_outcomes_distinguish_cache_user_choices_and_lookup_failures() {
    let (_dir, store) = store(vec![source("playlist", "abcdefg", &[(0, false)])]);
    let track = song("dz:trace", "Low Tide", 214.);
    let wait = Duration::from_secs(20);
    let lookup = Arc::new(Failing(AtomicUsize::new(0)));
    let inspect = |row| find_traced(&store, lookup.clone(), row, wait, None);
    let (_, outcome, cached) = inspect(&track).await;
    assert_eq!((outcome, cached), (LookupOutcome::Ambiguous, true));
    decide(&store, &track, "abcdefg", "choose").unwrap();
    assert_eq!(inspect(&track).await.1, LookupOutcome::Matched);
    decide(&store, &track, "abcdefg", "refuse").unwrap();
    assert_eq!(inspect(&track).await.1, LookupOutcome::Refused);
    assert_eq!(lookup.0.load(Ordering::SeqCst), 0);
    let mut other = track.clone();
    other.album = Some("Test Unavailable Album".into());
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let trace = crate::playback_sources::SourceTrace::new(None, None, None)
        .with_test_sink(Arc::new(move |event| seen.lock().unwrap().push(event)));
    let (_, outcome, cached) =
        find_traced(&store, lookup.clone(), &other, wait, Some(&trace)).await;
    assert_eq!((outcome, cached), (LookupOutcome::Failed, false));
    assert_eq!(inspect(&other).await.1, LookupOutcome::Paused);
    let captured = events.lock().unwrap();
    assert_eq!(captured[0]["phase"], "album_lookup_complete");
    assert_eq!(captured[0]["details"], json!({"albumOutcome":"failed"}));
    assert!(crate::playback_diagnostics::sanitize_details(
        json!({"albumOutcome":"private failure text"})
    )
    .is_empty());
}

#[test]
fn dated_whole_album_heading_preserves_validated_chapter_after_extraction() {
    let tracks = [
        song("mb:1", "Low Tide", 214.),
        song("mb:2", "Nine Lamps", 305.),
    ];
    let id = "abcdefg0000";
    let mut upload = Candidate {
        provider: "youtube".into(),
        id: format!("youtube:{id}"),
        title: "Umbrella Weather: The Fixtures, 1978 (Archive Upload)".into(),
        duration_seconds: Some(519.),
        chapters: Some(
            serde_json::from_value(json!([
                {"id":"one","title":"Low Tide","startTime":0,"endTime":214,"confidence":"high"},
                {"id":"two","title":"Nine Lamps","startTime":214,"endTime":519,"confidence":"high"}
            ]))
            .unwrap(),
        ),
        ..Default::default()
    };
    assert!(names_album(
        &upload.title,
        "",
        &["The Fixtures"],
        &["Umbrella Weather"]
    ));
    let source = video_source(id, &upload, &songs_of(&tracks)).unwrap();
    let (_dir, store) = store(vec![source]);
    let track = &tracks[1];
    note_checked(&store, track);
    let chosen = remembered(&store, track).unwrap();
    assert_eq!(
        crate::playback_sources::dated_album_caption(track, &chosen.title),
        Some(false)
    );
    assert!(crate::playback_sources::album_extraction_matches(
        &store,
        track,
        &chosen,
        Some(&upload)
    ));
    mark(Some(&mut upload), &chosen);
    let section = section_range(Some(&upload), None).unwrap();
    assert_eq!((section.start_time, section.end_time), (214., 519.));
}

#[test]
fn one_failed_playlist_keeps_other_mappings_without_a_negative_cache_hit() {
    let (sources, complete) = playlist_results(vec![
        Err("unavailable".into()),
        Ok(Some((10., source("playlist", "abc1234", &[(0, true)])))),
    ]);
    assert!(!complete);
    let (_dir, store) = store(sources);
    let first = song("mb:1", "Low Tide", 214.);
    let second = song("mb:2", "Nine Lamps", 305.);
    let mut album = known_album(&store, &first).unwrap();
    album.incomplete = !complete;
    store
        .set_provider_cache(
            CACHE,
            &found_key(&store, &first).unwrap(),
            &json!(album),
            PAUSE_TTL,
        )
        .unwrap();
    let saved = known_album(&store, &second).unwrap();
    note_checked(&store, &first);
    note_checked(&store, &second);
    assert_eq!(
        lookup_result(&store, &first, &saved).1,
        LookupOutcome::Matched
    );
    assert_eq!(
        lookup_result(&store, &second, &saved).1,
        LookupOutcome::Failed
    );
}
