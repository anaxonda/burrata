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
    let (_, found) = playlist_source("list", &text, &videos, &names, &songs, &settings).unwrap();
    assert_eq!(found.songs.len(), 5);
    assert!(found.songs.iter().all(|song| song.sure));
    assert_eq!(found.songs[4].video_id, "video-00004");
}

/// Marks `track` as refused by the ordinary rules a moment ago.
pub(crate) fn note_refused(store: &Store, track: &Track) {
    store
        .set_provider_cache(CACHE, &refused_key(track), &json!(true), 60)
        .unwrap();
}
