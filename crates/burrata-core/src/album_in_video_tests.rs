use super::*;

fn songs(rows: &[(&str, f64)]) -> Vec<AlbumSong> {
    rows.iter()
        .map(|(title, seconds)| AlbumSong {
            title: (*title).into(),
            seconds: Some(*seconds),
        })
        .collect()
}
fn marks(rows: &[(f64, &str)]) -> Vec<TimeMark> {
    rows.iter()
        .map(|(seconds, title)| TimeMark {
            seconds: *seconds,
            title: (*title).into(),
        })
        .collect()
}
fn koray() -> Vec<AlbumSong> {
    songs(&[
        ("Karlı Dağlar", 222.0),
        ("Sır", 168.0),
        ("Hele Yar", 381.0),
        ("Korkulu Rüya", 90.0),
        ("Yalnızlar Rıhtımı", 274.0),
        ("Cemalim", 466.0),
        ("İnat", 134.0),
        ("Türkü", 536.0),
    ])
}

#[test]
fn reads_times_before_and_after_the_title() {
    let found = time_list(
        "Tracklist:\n1. It Could Happen To You 0:00\n2. Early Summer 10:49\n00:57 - 3. Music\n\
         [1:06:00] Magic Window - 1:07:46\nBuy it 24/7 at 12:75\n5. Old 1:00",
    );
    assert_eq!(
        found.iter().map(|mark| mark.seconds).collect::<Vec<_>>(),
        [0.0, 649.0, 3960.0]
    );
    assert_eq!(found[0].title, "1. It Could Happen To You");
    assert_eq!(found[2].title, "Magic Window");
}

#[test]
fn chapters_of_a_vinyl_rip_cover_the_run_in_and_the_turned_side() {
    let chapters = marks(&[
        (18.0, "Karli Daglar"),
        (245.0, "Sir"),
        (414.0, "Hele Yar"),
        (794.0, "Korkulu Rüya"),
        (884.0, "Yalnizlar Rihtimi"),
        (1190.0, "Cemalim"),
        (1657.0, "Inat"),
        (1791.0, "Türkü"),
    ]);
    let found = album_starts(&koray(), 2338.0, &chapters, "").unwrap();
    assert_eq!(found[0], (18.0, 245.0));
    assert_eq!(found[7], (1791.0, 2338.0));
}

#[test]
fn a_wrong_list_of_times_is_refused_instead_of_estimated() {
    // The uploader put "Bitten" and "The Prisoner" a minute late.
    let album = songs(&[
        ("Diana", 276.0),
        ("The Herald", 731.0),
        ("Drip Drip", 652.0),
        ("Song to Comus", 450.0),
        ("The Bite", 329.0),
        ("Bitten", 139.0),
        ("The Prisoner", 378.0),
    ]);
    let list = "0:00 Diana\n4:35 The Herald\n16:45 Drip Drip\n27:36 Song To Comus\n\
                35:05 The Bite\n41:34 Bitten\n43:52 The Prisoner";
    assert_eq!(album_starts(&album, 2955.0, &[], list), None);
    let right = list.replace("41:34", "40:34").replace("43:52", "42:53");
    let found = album_starts(&album, 2955.0, &[], &right).unwrap();
    assert_eq!(found[5].0, 2434.0);
}

#[test]
fn sides_alone_are_no_starts() {
    let sides = marks(&[(0.0, "SIDE A"), (1135.0, "SIDE B")]);
    assert_eq!(album_starts(&koray(), 2290.0, &sides, ""), None);
}

#[test]
fn a_length_that_may_hide_a_bonus_song_is_refused() {
    assert!(length_fits(&koray(), 2271.0 + 55.0));
    assert!(!length_fits(&koray(), 2271.0 + 100.0));
    assert!(!length_fits(&koray(), 2271.0 - 60.0));
    let mut unknown = koray();
    unknown[2].seconds = None;
    assert!(!length_fits(&unknown, 2271.0));
}

#[test]
fn the_caption_has_to_name_artist_and_album() {
    let (artist, album) = (["Ryo Fukui"], ["Scenery"]);
    assert!(names_album(
        "Ryo Fukui - Scenery 1976 (Full Album)",
        "x",
        &artist,
        &album
    ));
    assert!(names_album(
        "Scenery (full album)",
        "Ryo Fukui - Topic",
        &artist,
        &album
    ));
    assert!(!names_album(
        "Ryo Fukui - Mellow Dream",
        "x",
        &artist,
        &album
    ));
    assert!(!names_album(
        "Ryo Fukui - Scenery Live",
        "x",
        &artist,
        &album
    ));
}

fn five_of_one_length() -> Vec<AlbumSong> {
    songs(&[
        ("Orchard", 180.0),
        ("Low Tide", 180.0),
        ("Nine Lamps", 180.0),
        ("Glass Harbour", 180.0),
        ("Long Field", 180.0),
    ])
}

/// The songs of `five_of_one_length` as chapters in the order given, after `intro` seconds.
fn in_order(order: [usize; 5], intro: f64) -> Vec<TimeMark> {
    let songs = five_of_one_length();
    let first = (intro > 0.0).then(|| TimeMark {
        seconds: 0.0,
        title: "Intro".into(),
    });
    let rest = order.iter().enumerate().map(|(at, song)| TimeMark {
        seconds: intro + 180.0 * at as f64,
        title: songs[*song].title.clone(),
    });
    first.into_iter().chain(rest).collect()
}

#[test]
fn titles_win_over_position_when_all_songs_are_equally_long() {
    for intro in [0.0, 12.0] {
        for order in [[0, 1, 2, 3, 4], [4, 3, 2, 1, 0], [2, 0, 4, 1, 3]] {
            let chapters = in_order(order, intro);
            let found = album_starts(&five_of_one_length(), 900.0 + intro, &chapters, "").unwrap();
            for (at, song) in order.iter().enumerate() {
                let start = intro + 180.0 * at as f64;
                assert_eq!(found[*song], (start, start + 180.0), "{order:?} {intro}");
            }
        }
    }
}

#[test]
fn a_mark_that_names_another_song_refuses_the_list() {
    // One title cannot be read, so the others cannot be put in order; they are not guessed.
    let mut chapters = in_order([4, 3, 2, 1, 0], 0.0);
    chapters[1].title = "???".into();
    assert_eq!(
        album_starts(&five_of_one_length(), 900.0, &chapters, ""),
        None
    );
}

#[test]
fn equal_lengths_without_titles_say_nothing() {
    let mut chapters = in_order([0, 1, 2, 3, 4], 0.0);
    for (i, mark) in chapters.iter_mut().enumerate() {
        mark.title = format!("Part {}", i + 1);
    }
    assert_eq!(
        album_starts(&five_of_one_length(), 900.0, &chapters, ""),
        None
    );
    // Different lengths in the album's order do.
    let mut at = 0.0;
    let chapters: Vec<TimeMark> = koray()
        .iter()
        .enumerate()
        .map(|(i, song)| {
            let mark = TimeMark {
                seconds: at,
                title: format!("Part {}", i + 1),
            };
            at += song.seconds.unwrap();
            mark
        })
        .collect();
    assert!(album_starts(&koray(), at, &chapters, "").is_some());
}

#[test]
fn a_title_inside_a_longer_one_is_not_that_song() {
    let album = songs(&[("Love", 180.0), ("Love Song", 180.0), ("Rain", 180.0)]);
    let chapters = marks(&[(0.0, "Love Song"), (180.0, "Love"), (360.0, "Rain")]);
    let found = album_starts(&album, 540.0, &chapters, "").unwrap();
    assert_eq!((found[0].0, found[1].0), (180.0, 0.0));
}
