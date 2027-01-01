//! Which videos of a YouTube playlist are the songs of an album.
//!
//! Only for songs that have no source of their own. Order and lengths identify an album much
//! better than titles do, because titles come in every script and spelling. A run of videos counts
//! by itself, whatever else the playlist holds. Its score says in bits how unlikely the agreement
//! is by chance: each song counts for as much as its length is unusual, in general, on this album
//! and in this playlist, and every choice made to find the run is paid for.
use crate::matching::normalize;
use crate::text_fold::search_fold;

const MAX_SONGS: usize = 120;
/// Four pages of a playlist.
pub const MAX_VIDEOS: usize = 200;
const MAX_RUNS: usize = 4;
/// A video that names the song it is paired with.
const NAMED_SONG: f64 = 4.0;
/// A playlist that names the album.
const NAMED_ALBUM: f64 = 5.0;
/// For each song or video skipped inside a run.
const SKIPPED: f64 = 3.0;
/// Enough to play from without asking: see the trial in `album_alignment_tests.rs`.
const SURE_BITS: f64 = 15.0;
const SURE_SONGS: usize = 4;
/// Enough to be worth offering.
const NOTABLE_BITS: f64 = 6.0;

#[derive(Debug, Clone, Default)]
pub struct AlbumSong {
    pub title: String,
    pub seconds: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct ListedVideo {
    pub title: String,
    pub channel: String,
    pub seconds: Option<f64>,
}

/// The allowed length difference for album playlists. It never applies to single songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlbumLengthTolerance {
    Strict,
    #[default]
    Normal,
    Loose,
}

impl AlbumLengthTolerance {
    pub fn seconds(self) -> f64 {
        match self {
            Self::Strict => 2.0,
            Self::Normal => 4.0,
            Self::Loose => 8.0,
        }
    }
    /// How much faster or slower a rip may run.
    pub fn speed(self) -> f64 {
        match self {
            Self::Strict => 0.01,
            Self::Normal => 0.03,
            Self::Loose => 0.05,
        }
    }
    /// The same extra seconds on every video.
    pub fn extra(self) -> f64 {
        match self {
            Self::Strict => 2.0,
            Self::Normal => 5.0,
            Self::Loose => 10.0,
        }
    }
}

/// How often a song has about this length: log-normal around 3:45, never rarer than 1 in 400.
fn length_share(seconds: f64, window: f64) -> f64 {
    let z = (seconds.max(1.0) / 225.0).ln() / 0.45;
    let density = (-0.5 * z * z).exp() / (seconds.max(1.0) * 0.45 * 2.507);
    (density * window).clamp(0.0025, 1.0)
}

fn padded(value: &str) -> String {
    format!(" {} ", normalize(&search_fold(value)))
}

/// Scripts without spaces between words cannot be compared by words.
fn unspaced(value: &str) -> bool {
    value
        .chars()
        .any(|c| matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xF900..=0xFAFF | 0x0E00..=0x0E7F))
}

fn contains(text: &str, part: &str) -> bool {
    let inner = part.trim();
    match inner.chars().count() {
        0 => false,
        1 => text == part,
        _ if unspaced(inner) => text.contains(inner),
        _ => text.contains(part),
    }
}

fn nearly_equal(left: &str, right: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (left.chars().collect(), right.chars().collect());
    let longest = a.len().max(b.len());
    let allowed = longest / 6;
    if allowed == 0 || a.len().abs_diff(b.len()) > allowed || longest > 120 {
        return left == right;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (corner + usize::from(x != y))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            corner = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()] <= allowed
}

/// Which songs each video names. A song whose title is part of most captions (the title track of
/// the album, usually) or part of a longer title that is named as well says nothing.
fn named_songs(songs: &[AlbumSong], videos: &[ListedVideo], names: &[&str]) -> Vec<Vec<bool>> {
    let titles: Vec<String> = songs.iter().map(|song| padded(&song.title)).collect();
    let strip: Vec<String> = names.iter().map(|name| padded(name)).collect();
    let captions: Vec<(String, String)> = videos
        .iter()
        .map(|video| {
            let caption = padded(&video.title);
            let mut rest = caption.clone();
            for name in strip.iter().filter(|name| name.trim().chars().count() > 1) {
                let cut = rest.replacen(name.as_str(), " ", 1);
                if !cut.trim().is_empty() {
                    rest = cut;
                }
            }
            (caption, rest)
        })
        .collect();
    let common: Vec<bool> = titles
        .iter()
        .map(|title| {
            let hits = captions.iter().filter(|(all, _)| contains(all, title));
            videos.len() > 3 && hits.count() * 2 > videos.len()
        })
        .collect();
    captions
        .iter()
        .map(|(caption, rest)| {
            let hit: Vec<bool> = titles
                .iter()
                .enumerate()
                .map(|(i, title)| {
                    let text = if common[i] { rest } else { caption };
                    contains(text, title) || nearly_equal(rest.trim(), title.trim())
                })
                .collect();
            (0..titles.len())
                .map(|i| {
                    hit[i]
                        && !(0..titles.len()).any(|other| {
                            other != i
                                && hit[other]
                                && titles[other].len() > titles[i].len()
                                && contains(&titles[other], &titles[i])
                        })
                })
                .collect()
        })
        .collect()
}

/// Whether a text names the artist or album, by whole words.
pub fn mentions(text: &str, name: &str) -> bool {
    contains(&padded(text), &padded(name))
}

/// Whether a caption names the song, for lists that hold only this album.
pub fn same_song(caption: &str, song: &str) -> bool {
    let (caption, song) = (padded(caption), padded(song));
    contains(&caption, &song)
        || contains(&song, &caption)
        || nearly_equal(caption.trim(), song.trim())
}

const OTHER_VERSION: &[&str] = &[
    "live",
    "cover",
    "covered",
    "remix",
    "karaoke",
    "instrumental",
    "nightcore",
    "slowed",
    "reverb",
    "sped up",
    "speed up",
    "tribute",
    "made famous",
    "in the style of",
    "originally performed",
    "backing track",
    "off vocal",
    "tab",
    "tabs",
    "lesson",
    "outtake",
    "alternate",
    "edit",
    "extended",
    "dub",
    "re recorded",
    "rerecorded",
    "acoustic",
    "demo",
    "rehearsal",
    "reaction",
    "8d",
    "432 hz",
    "432hz",
    "stretched",
    "концерт",
    "кавер",
    "караоке",
    "ремикс",
    "акустика",
    "ao vivo",
    "en vivo",
    "ライブ",
    "カラオケ",
    "カバー",
    "현장",
    "커버",
    "翻唱",
    "现场",
    "現場",
];

/// A "version" that is the same recording.
const SAME_VERSION: &[&str] = &[
    "album",
    "lp",
    "original",
    "remastered",
    "remaster",
    "official",
];

/// Whether the caption names a version that neither the song nor the album is.
pub fn names_other_version(caption: &str, song: &str, album: &str) -> bool {
    names_other(caption, song, album, &["version"])
}

/// The same for a single video, where "2019 mix" is another version. In the title of a playlist
/// "mix" only means that it is one.
fn video_names_other_version(caption: &str, song: &str, album: &str) -> bool {
    names_other(caption, song, album, &["version", "mix"])
}

fn names_other(caption: &str, song: &str, album: &str, kinds: &[&str]) -> bool {
    let (mut caption, song, album) = (padded(caption), padded(song), padded(album));
    for kind in kinds {
        for word in SAME_VERSION {
            caption = caption.replace(&format!(" {word} {kind} "), " ");
        }
    }
    OTHER_VERSION.iter().chain(kinds).any(|word| {
        let word = format!(" {word} ");
        contains(&caption, &word) && !contains(&song, &word) && !contains(&album, &word)
    })
}

/// What the playlist itself says.
#[derive(Debug, Clone, Default)]
pub struct PlaylistText {
    pub title: String,
    pub owner: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SongVideo {
    pub song: usize,
    pub video: usize,
    /// Certain enough to play without asking.
    pub sure: bool,
    pub bits: f64,
    /// Songs in the same run.
    pub run: usize,
    /// Distinguish equally long, equally scored runs within this result.
    pub run_index: usize,
}

struct Grid<'a> {
    songs: &'a [AlbumSong],
    videos: Vec<&'a ListedVideo>,
    /// What a pair is worth besides its length; `None` when it cannot be a pair.
    base: Vec<Vec<Option<f64>>>,
    tolerance: f64,
}

type Run = (f64, Vec<(usize, usize)>);

impl Grid<'_> {
    /// The best run of pairs in order, when a video is as long as its song times `speed` plus
    /// `extra`.
    fn best_run(&self, speed: f64, extra: f64) -> Run {
        let (n, m) = (self.songs.len(), self.videos.len());
        let at = |i: usize, j: usize| i * (m + 1) + j;
        let mut score = vec![0.0f64; (n + 1) * (m + 1)];
        let mut paired = vec![false; score.len()];
        let mut best = (0.0, 0, 0);
        for i in 1..=n {
            let Some(length) = self.songs[i - 1].seconds else {
                continue;
            };
            for j in 1..=m {
                let skip = score[at(i - 1, j)].max(score[at(i, j - 1)]) - SKIPPED;
                let pair = self.base[i - 1][j - 1]
                    .zip(self.videos[j - 1].seconds)
                    .map(|(base, seconds)| (base, (seconds - length * speed - extra).abs()))
                    .filter(|(_, off)| *off <= self.tolerance)
                    .map(|(base, off)| score[at(i - 1, j - 1)] + base + 0.5 - off / self.tolerance);
                paired[at(i, j)] = pair.is_some_and(|pair| pair > skip.max(0.0));
                score[at(i, j)] = pair.unwrap_or(0.0).max(skip).max(0.0);
                if score[at(i, j)] > best.0 {
                    best = (score[at(i, j)], i, j);
                }
            }
        }
        let (bits, mut i, mut j) = best;
        let mut pairs = Vec::new();
        while i > 0 && j > 0 && score[at(i, j)] > 0.0 {
            if paired[at(i, j)] {
                pairs.push((i - 1, j - 1));
                (i, j) = (i - 1, j - 1);
            } else if score[at(i - 1, j)] >= score[at(i, j - 1)] {
                i -= 1;
            } else {
                j -= 1;
            }
        }
        pairs.reverse();
        (bits, pairs)
    }
}

/// The songs of one edition of an album among the videos of a playlist, by song. `artists` and
/// `albums` are all known names.
pub fn songs_in_playlist(
    songs: &[AlbumSong],
    videos: &[ListedVideo],
    text: &PlaylistText,
    artists: &[&str],
    albums: &[&str],
    allowed: AlbumLengthTolerance,
) -> Vec<SongVideo> {
    let album = albums.first().copied().unwrap_or_default();
    if songs.len() > MAX_SONGS
        || videos.len() > MAX_VIDEOS
        || names_other_version(&text.title, "", album)
    {
        return Vec::new();
    }
    let tolerance = allowed.seconds();
    let names: Vec<&str> = artists.iter().chain(albums).copied().collect();
    let named = named_songs(songs, videos, &names);
    let near = |length: f64, all: &mut dyn Iterator<Item = Option<f64>>| {
        all.flatten()
            .filter(|s| (s - length).abs() <= tolerance)
            .count()
    };
    let worth: Vec<f64> = songs
        .iter()
        .map(|song| {
            let length = song.seconds.unwrap_or_default();
            // Without the song itself.
            let twins = near(length, &mut songs.iter().map(|s| s.seconds)).saturating_sub(1);
            let listed = near(length, &mut videos.iter().map(|v| v.seconds)).saturating_sub(1);
            -length_share(length, 2.0 * tolerance + 1.0)
                .max(twins as f64 / songs.len().max(2) as f64)
                .max(listed as f64 / videos.len().max(2) as f64)
                .log2()
        })
        .collect();
    let mut base: Vec<Vec<Option<f64>>> = (0..songs.len())
        .map(|i| {
            (0..videos.len())
                .map(|j| {
                    let own = named[j][i];
                    // A video that names another song of the album, or another version.
                    let other = !own && named[j].contains(&true);
                    (!other && !video_names_other_version(&videos[j].title, &songs[i].title, album))
                        .then(|| worth[i] + if own { NAMED_SONG } else { 0.0 })
                })
                .collect()
        })
        .collect();
    let steps = (allowed.speed() / 0.005).round() as i32;
    let extras = allowed.extra() as i32;
    let readings = (f64::from(2 * steps + 1) * f64::from(extras + 2)).log2();
    let places = ((songs.len() * videos.len()).max(1) as f64).log2();
    let head = [padded(&text.title), padded(&text.owner)];
    let says = |text: &str, names: &[&str]| names.iter().any(|n| contains(text, &padded(n)));
    // The name of an album is often an ordinary word: the owner's name is no evidence for it.
    let album_named = says(&head[0], albums);
    let artist_named = head.iter().any(|text| says(text, artists));
    let mut found: Vec<SongVideo> = Vec::new();
    for run_index in 0..MAX_RUNS {
        let mut best: (f64, Vec<(usize, usize)>) = (f64::MIN, Vec::new());
        for reversed in [false, true] {
            let mut grid = Grid {
                songs,
                videos: videos.iter().collect(),
                base: base.clone(),
                tolerance,
            };
            if reversed {
                grid.videos.reverse();
                grid.base.iter_mut().for_each(|row| row.reverse());
            }
            for step in -steps..=steps {
                for extra in -1..=extras {
                    let (bits, mut pairs) =
                        grid.best_run(1.0 + f64::from(step) * 0.005, f64::from(extra));
                    // The plain reading needs no search for speed and extra seconds.
                    let plain = step == 0 && (0..=1).contains(&extra);
                    let bits = bits
                        - places
                        - if plain { 1.0 } else { readings }
                        - if reversed { 1.0 } else { 0.0 };
                    if bits > best.0 {
                        if reversed {
                            pairs.iter_mut().for_each(|p| p.1 = videos.len() - 1 - p.1);
                        }
                        best = (bits, pairs);
                    }
                }
            }
        }
        let (mut bits, pairs) = best;
        if bits < NOTABLE_BITS || pairs.len() < 2 {
            break;
        }
        if album_named {
            bits += NAMED_ALBUM;
        }
        let credits = |video: usize| {
            says(&padded(&videos[video].title), artists)
                || says(&padded(&videos[video].channel), artists)
        };
        let credited = pairs.iter().filter(|(_, j)| credits(*j)).count() * 2 > pairs.len();
        let sure = (artist_named || credited) && bits >= SURE_BITS && pairs.len() >= SURE_SONGS;
        for &(song, video) in &pairs {
            found.push(SongVideo {
                song,
                video,
                // Among videos that name the artist, one that does not is a stranger.
                sure: sure && (!credited || credits(video) || named[video][song]),
                bits,
                run: pairs.len(),
                run_index,
            });
            base[song].fill(None);
            base.iter_mut().for_each(|row| row[video] = None);
        }
    }
    found.sort_by_key(|pair| pair.song);
    found
}

#[cfg(test)]
#[path = "album_alignment_tests.rs"]
mod tests;
