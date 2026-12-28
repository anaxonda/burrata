//! Where the songs of an album start in a video that holds the whole album.
//!
//! The video's own chapters come first, then a list of times in its description. Both are only
//! used when they agree with the track list. Starts are never worked out from song lengths.
use crate::album_alignment::{mentions, names_other_version, same_song, AlbumSong};

/// How much longer or shorter than its songs a video of the whole album may be. Uploads are
/// longer because of pauses, the run-in groove and end cards. More than a minute can hide a bonus
/// song, which would move every later start.
const LONGER: f64 = 0.04;
const SHORTER: f64 = 0.02;
const MOST_SECONDS: f64 = 60.0;

#[derive(Debug, Clone, PartialEq)]
pub struct TimeMark {
    pub seconds: f64,
    pub title: String,
}

/// "1:02:03" or "4:05" at the start of `text`: the seconds and the bytes read.
fn clock(text: &str) -> Option<(f64, usize)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != ':')
        .unwrap_or(text.len());
    let parts: Vec<&str> = text[..end].split(':').collect();
    if !(2..=3).contains(&parts.len())
        || parts[0].is_empty()
        || parts[0].len() > 3
        || parts[1..].iter().any(|part| part.len() != 2)
    {
        return None;
    }
    let mut seconds = 0u32;
    for (i, part) in parts.iter().enumerate() {
        let value: u32 = part.parse().ok()?;
        if i > 0 && value > 59 {
            return None;
        }
        seconds = seconds * 60 + value;
    }
    Some((f64::from(seconds), end))
}

/// The rising list of times in a description. Lines without a time are skipped; a line with two
/// times is a range and counts by its start.
pub fn time_list(description: &str) -> Vec<TimeMark> {
    let mut marks: Vec<TimeMark> = Vec::new();
    for line in description.lines().take(400) {
        let mut found = None;
        let mut rest = String::new();
        let mut at = 0;
        let mut previous = ' ';
        while at < line.len() {
            let here = &line[at..];
            let c = here.chars().next().unwrap_or(' ');
            if c.is_ascii_digit() && !previous.is_ascii_digit() && previous != ':' {
                if let Some((seconds, used)) = clock(here) {
                    found.get_or_insert(seconds);
                    at += used;
                    previous = ':';
                    continue;
                }
            }
            rest.push(c);
            previous = c;
            at += c.len_utf8();
        }
        let title = rest
            .trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '(' | ')' | '?' | '!'))
            .to_owned();
        if let Some(seconds) = found.filter(|_| !title.is_empty() && title.chars().count() <= 200) {
            if marks.last().is_none_or(|last| seconds > last.seconds) {
                marks.push(TimeMark { seconds, title });
            }
        }
    }
    marks
}

/// Whether a video is about as long as the album, so that it can hold all of it.
pub fn length_fits(songs: &[AlbumSong], video_seconds: f64) -> bool {
    total(songs).is_some_and(|sum| {
        let off = video_seconds - sum;
        off.abs() <= MOST_SECONDS && off >= -SHORTER * sum && off <= LONGER * sum
    })
}

/// Whether the caption or channel names both the artist and the album, and no other version of it.
/// Without that an equal length means nothing: albums of one length are common.
pub fn names_album(caption: &str, channel: &str, artists: &[&str], albums: &[&str]) -> bool {
    let whole = format!("{caption} {channel}");
    artists.iter().any(|artist| mentions(&whole, artist))
        && albums
            .iter()
            .any(|album| mentions(caption, album) && !names_other_version(caption, "", album))
}

fn total(songs: &[AlbumSong]) -> Option<f64> {
    let sum = songs
        .iter()
        .map(|song| song.seconds.filter(|s| s.is_finite() && *s > 0.0))
        .sum::<Option<f64>>()?;
    (songs.len() >= 2 && sum > 0.0).then_some(sum)
}

/// The songs each mark names. "Love Song" does not name "Love" when both are on the album.
fn named_by(marks: &[TimeMark], songs: &[AlbumSong]) -> Vec<Vec<usize>> {
    marks
        .iter()
        .map(|mark| {
            let held: Vec<usize> = (0..songs.len())
                .filter(|&i| mentions(&mark.title, &songs[i].title))
                .collect();
            if held.is_empty() {
                // Shortened or slightly misspelt.
                return (0..songs.len())
                    .filter(|&i| same_song(&mark.title, &songs[i].title))
                    .collect();
            }
            held.iter()
                .copied()
                .filter(|&i| {
                    !held.iter().any(|&other| {
                        songs[other].title.len() > songs[i].title.len()
                            && mentions(&songs[other].title, &songs[i].title)
                    })
                })
                .collect()
        })
        .collect()
}

fn length_room(seconds: f64) -> f64 {
    (seconds * 0.05).max(8.0)
}

/// How many clearly different lengths the songs have. Songs of one length say nothing about
/// their order.
fn different_lengths(songs: &[AlbumSong]) -> usize {
    let mut lengths: Vec<f64> = songs.iter().filter_map(|song| song.seconds).collect();
    lengths.sort_by(f64::total_cmp);
    let mut count = 0;
    let mut last = f64::NEG_INFINITY;
    for seconds in lengths {
        if seconds - last > length_room(seconds) {
            count += 1;
            last = seconds;
        }
    }
    count
}

/// Marks that name every song, in whatever order they come.
fn from_titles(
    songs: &[AlbumSong],
    video_seconds: f64,
    marks: &[TimeMark],
    named: &[Vec<usize>],
) -> Option<Vec<(f64, f64)>> {
    let end = |j: usize| marks.get(j + 1).map_or(video_seconds, |mark| mark.seconds);
    let mut used = std::collections::BTreeSet::new();
    songs
        .iter()
        .enumerate()
        .map(|(i, song)| {
            let need = song.seconds?;
            // Two versions of one song tell themselves apart by length, or not at all.
            let mut hits = (0..marks.len()).filter(|&j| {
                let room = end(j) - marks[j].seconds;
                named[j].contains(&i) && (room - need).abs() <= length_room(need)
            });
            let hit = hits.next().filter(|_| hits.next().is_none())?;
            used.insert(hit).then(|| (marks[hit].seconds, end(hit)))
        })
        .collect()
}

/// Check marks against the track list: as many marks in a row as the album has songs, each long
/// enough for its song. A mark may run on over the pause where a record is turned, but none may
/// name another song of the album than the one in its place.
fn from_marks(
    songs: &[AlbumSong],
    video_seconds: f64,
    marks: &[TimeMark],
    named: &[Vec<usize>],
) -> Option<Vec<(f64, f64)>> {
    if songs.len() < 2 || marks.len() < songs.len() || marks.len() > songs.len() + 6 {
        return None;
    }
    let end = |j: usize| marks.get(j + 1).map_or(video_seconds, |mark| mark.seconds);
    let telling = songs.len() >= 5 && different_lengths(songs) >= (songs.len() / 2).max(3);
    let mut fitting = (0..=marks.len() - songs.len()).filter(|first| {
        let (mut lengths, mut titles) = (0, 0);
        for (i, song) in songs.iter().enumerate() {
            let room = end(first + i) - marks[first + i].seconds;
            let names = &named[first + i];
            if !names.is_empty() && !names.contains(&i) {
                return false;
            }
            titles += usize::from(!names.is_empty());
            let Some(need) = song.seconds else {
                continue;
            };
            let spare = room - need;
            if spare < -length_room(need) {
                return false;
            }
            if spare <= length_room(need) {
                lengths += 1;
            } else if names.is_empty() && i + 1 < songs.len() {
                return false;
            }
        }
        titles * 3 >= songs.len() * 2 || telling && lengths + 1 >= songs.len()
    });
    let first = fitting.next()?;
    if fitting.next().is_some() {
        return None;
    }
    Some(
        songs
            .iter()
            .enumerate()
            .map(|(i, song)| {
                let start = marks[first + i].seconds;
                let stop = end(first + i);
                // The last mark runs to the end of the video, over any end card.
                let longest = song.seconds.map_or(stop, |s| start + s * 1.05 + 8.0);
                let last = first + i + 1 == marks.len();
                (start, if last { stop.min(longest) } else { stop })
            })
            .collect(),
    )
}

/// Start and end of every song, in album order.
pub fn album_starts(
    songs: &[AlbumSong],
    video_seconds: f64,
    chapters: &[TimeMark],
    description: &str,
) -> Option<Vec<(f64, f64)>> {
    if !video_seconds.is_finite() || video_seconds <= 0.0 || songs.len() < 2 {
        return None;
    }
    let listed = time_list(description);
    let from = |marks: &[TimeMark]| {
        let named = named_by(marks, songs);
        from_titles(songs, video_seconds, marks, &named)
            .or_else(|| from_marks(songs, video_seconds, marks, &named))
    };
    from(chapters).or_else(|| from(&listed))
}

#[cfg(test)]
#[path = "album_in_video_tests.rs"]
mod tests;
