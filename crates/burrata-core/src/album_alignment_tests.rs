use super::*;

#[derive(Clone)]
struct Album {
    key: &'static str,
    title: &'static str,
    artists: Vec<&'static str>,
    songs: Vec<AlbumSong>,
}
struct Playlist {
    title: &'static str,
    key: &'static str,
    /// Certain songs on the best edition.
    sure: usize,
    videos: Vec<ListedVideo>,
}

/// Real playlists. All certain pairs were checked by hand: none is another song or recording.
fn trial() -> (Vec<Album>, Vec<Playlist>) {
    let (mut albums, mut lists) = (Vec::<Album>::new(), Vec::<Playlist>::new());
    for line in include_str!("../fixtures/album-playlists.tsv").lines() {
        let cell: Vec<&'static str> = line.split('\t').collect();
        match cell[0] {
            "A" => albums.push(Album {
                key: cell[1],
                title: cell[2],
                artists: cell[3].split('|').collect(),
                songs: Vec::new(),
            }),
            "S" => albums.last_mut().unwrap().songs.push(AlbumSong {
                title: cell[1].into(),
                seconds: cell[2].parse().ok(),
            }),
            "P" => lists.push(Playlist {
                title: cell[1],
                key: cell[2],
                sure: cell[3].parse().unwrap(),
                videos: Vec::new(),
            }),
            "V" => lists
                .last_mut()
                .unwrap()
                .videos
                .push(video(cell[1], cell[2].parse().ok())),
            _ => {}
        }
    }
    (albums, lists)
}

fn video(title: &str, seconds: Option<f64>) -> ListedVideo {
    ListedVideo {
        title: title.into(),
        channel: String::new(),
        seconds,
    }
}

/// The certain pairs of song and video.
fn sure(
    album: &Album,
    title: &str,
    videos: &[ListedVideo],
    allowed: AlbumLengthTolerance,
) -> Vec<(usize, usize)> {
    let text = PlaylistText {
        title: title.into(),
        owner: String::new(),
    };
    songs_in_playlist(
        &album.songs,
        videos,
        &text,
        &album.artists,
        &[album.title],
        allowed,
    )
    .into_iter()
    .filter(|found| found.sure)
    .map(|found| (found.song, found.video))
    .collect()
}

const NORMAL: AlbumLengthTolerance = AlbumLengthTolerance::Normal;

#[test]
fn real_playlists_give_their_album_and_other_recordings_give_nothing() {
    let (albums, lists) = trial();
    for list in &lists {
        let best = albums
            .iter()
            .filter(|album| album.key == list.key)
            .map(|album| sure(album, list.title, &list.videos, NORMAL).len())
            .max();
        assert_eq!(best, Some(list.sure), "{}", list.title);
    }
}

#[test]
fn no_playlist_gives_songs_of_another_artist() {
    let (albums, lists) = trial();
    for allowed in [NORMAL, AlbumLengthTolerance::Loose] {
        for list in &lists {
            for album in albums.iter().filter(|album| album.key != list.key) {
                let found = sure(album, list.title, &list.videos, allowed);
                assert_eq!(found, [], "{} / {}", list.title, album.title);
            }
        }
    }
}

fn umbrella() -> Album {
    let rows = [
        ("Low Tide", 214.0),
        ("Glass Harbour", 187.0),
        ("Nine Lamps", 305.0),
        ("Orchard", 143.0),
        ("The Long Field", 412.0),
        ("Paper Boats", 226.0),
        ("Winter Post", 268.0),
        ("Homeward", 171.0),
    ];
    Album {
        key: "",
        title: "Umbrella Weather",
        artists: vec!["The Fixtures"],
        songs: rows
            .iter()
            .map(|(title, seconds)| AlbumSong {
                title: (*title).into(),
                seconds: Some(*seconds),
            })
            .collect(),
    }
}

fn rip(album: &Album, titled: bool, length: impl Fn(f64) -> f64) -> Vec<ListedVideo> {
    let row = |(i, song): (usize, &AlbumSong)| {
        let title = if titled {
            format!("The Fixtures - {}", song.title)
        } else {
            format!("side {}", i + 1)
        };
        video(&title, song.seconds.map(|s| length(s).round()))
    };
    album.songs.iter().enumerate().map(row).collect()
}

/// Everybody else's songs.
fn strangers(count: usize) -> Vec<ListedVideo> {
    let (_, lists) = trial();
    let all = lists.iter().flat_map(|list| list.videos.clone());
    all.cycle().take(count).collect()
}

const NAME: &str = "The Fixtures - Umbrella Weather";

#[test]
fn a_rip_may_run_fast_or_slow_and_carry_the_same_extra() {
    let album = umbrella();
    for (speed, extra) in [
        (1.0, 0.0),
        (0.97, 0.0),
        (1.03, 0.0),
        (1.0, 4.0),
        (0.98, 3.0),
    ] {
        let videos = rip(&album, false, |s| s * speed + extra);
        let found = sure(&album, NAME, &videos, NORMAL);
        assert_eq!(found.len(), 8, "{speed} {extra}");
    }
    let too_fast = rip(&album, false, |s| s * 0.9);
    assert_eq!(sure(&album, NAME, &too_fast, NORMAL), []);
}

#[test]
fn somebody_has_to_name_the_artist() {
    let album = umbrella();
    let videos = rip(&album, false, |s| s);
    assert_eq!(sure(&album, "my uploads", &videos, NORMAL), []);
    let titled = rip(&album, true, |s| s);
    assert_eq!(sure(&album, "my uploads", &titled, NORMAL).len(), 8);
}

#[test]
fn a_part_of_the_album_counts_whatever_else_the_playlist_holds() {
    let album = umbrella();
    let part = rip(&album, true, |s| s + 1.0)[2..7].to_vec();
    for count in [0, 60, 180] {
        let mut videos = strangers(count);
        let at = count / 2;
        videos.splice(at..at, part.iter().cloned());
        let found = sure(&album, "mixed", &videos, NORMAL);
        let expected: Vec<_> = (0..5).map(|i| (i + 2, at + i)).collect();
        assert_eq!(found, expected, "{count}");
    }
    // Three songs are no album.
    assert_eq!(sure(&album, NAME, &part[..3], NORMAL), []);
}

#[test]
fn several_albums_in_one_playlist_are_each_found() {
    let (albums, _) = trial();
    let other = albums.iter().find(|album| album.key == "tche").unwrap();
    let album = umbrella();
    let mut videos = rip(&album, true, |s| s);
    videos.extend(other.songs.iter().map(|song| {
        let title = format!("{} - {}", other.artists[0], song.title);
        video(&title, song.seconds)
    }));
    let found = sure(&album, "good records", &videos, NORMAL);
    assert!(found.len() == 8 && found.iter().all(|(song, video)| song == video));
    let found = sure(other, "good records", &videos, NORMAL);
    assert!(found.len() >= 8 && found.iter().all(|(song, video)| song + 8 == *video));
}

#[test]
fn missing_strange_repeated_and_moved_videos_are_allowed() {
    let album = umbrella();
    let mut videos = rip(&album, true, |s| s);
    videos.remove(3);
    // As long as "Orchard", but by somebody else.
    videos.insert(3, video("Somebody - Else", Some(143.0)));
    videos.insert(2, video("The Fixtures - Unreleased", Some(3478.0)));
    videos.push(video("The Fixtures - Nine Lamps", Some(305.0)));
    let found = sure(&album, NAME, &videos, NORMAL);
    assert_eq!(found.len(), 7);
    for (song, video) in found {
        assert!(videos[video].title.ends_with(&album.songs[song].title));
    }

    let mut backwards = rip(&album, true, |s| s);
    backwards.reverse();
    assert_eq!(sure(&album, NAME, &backwards, NORMAL).len(), 8);
}

#[test]
fn nearly_equal_lengths_need_titles() {
    let mut album = umbrella();
    for (i, song) in album.songs.iter_mut().enumerate() {
        song.seconds = Some(240.0 + (i % 3) as f64);
    }
    assert_eq!(sure(&album, NAME, &rip(&album, false, |s| s), NORMAL), []);
    let titled = rip(&album, true, |s| s);
    assert_eq!(sure(&album, NAME, &titled, NORMAL).len(), 8);
}

#[test]
fn another_version_is_left_out() {
    let album = umbrella();
    let mut videos = rip(&album, true, |s| s);
    videos[2].title += " (Live in Oslo)";
    videos[5].title += " (2019 mix)";
    let found = sure(&album, NAME, &videos, NORMAL);
    assert!(found.len() == 6 && found.iter().all(|(song, _)| *song != 2 && *song != 5));
    let plain = rip(&album, true, |s| s);
    assert_eq!(sure(&album, "my mix", &plain, NORMAL).len(), 8);
    for title in ["live", "tribute", "karaoke", "Remix", "cover"] {
        let title = format!("{NAME} {title}");
        assert_eq!(sure(&album, &title, &plain, NORMAL), [], "{title}");
    }
    assert!(!names_other_version("Live Forever", "Live Forever", ""));
    assert!(!names_other_version("Song (Live)", "Song", "Live at Home"));
    assert!(!names_other_version("Song (Album Version)", "Song", ""));
    assert!(names_other_version("Song (Her Version)", "Song", ""));
}

#[test]
fn titles_win_over_position_among_equally_long_videos() {
    let mut album = umbrella();
    album.songs.truncate(5);
    for song in &mut album.songs {
        song.seconds = Some(180.0);
    }
    for order in [[4, 3, 2, 1, 0], [2, 0, 4, 1, 3]] {
        let listed = rip(&album, true, |s| s);
        let mut videos: Vec<ListedVideo> = order.iter().map(|i| listed[*i].clone()).collect();
        videos.insert(0, video("The Fixtures - Intro", Some(12.0)));
        for (song, video) in sure(&album, NAME, &videos, NORMAL) {
            assert_eq!(order[video - 1], song, "{order:?}");
        }
        // Without titles, nothing.
        for video in &mut videos {
            video.title = "The Fixtures".into();
        }
        assert_eq!(sure(&album, NAME, &videos, NORMAL), []);
    }
}
