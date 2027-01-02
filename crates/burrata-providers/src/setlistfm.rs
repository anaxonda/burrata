//! Song names from setlist.fm, asked with the user's own key, only for a tape that lacks them.
//!
//! Their terms (https://www.setlist.fm/help/api-terms, updated 2019-10-14) allow only
//! short caching, ask for the link each answer carries, and are non-commercial. The public
//! API pages give no request numbers; the terms mention one request per three seconds, so
//! that is the pace kept here. Answers stay in memory and are never written to disk.
use chrono::NaiveDate;
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const API: &str = "https://api.setlist.fm/rest/1.0/search/setlists";
const KEEP: Duration = Duration::from_secs(3600);
const SPACING: Duration = Duration::from_secs(3);
const REFUSED_PAUSE: Duration = Duration::from_secs(3600);
const MAX_KEPT: usize = 64;
const MAX_BODY: usize = 1024 * 1024;
const MAX_SONGS: usize = 200;

pub const REFUSED: &str =
    "setlist.fm refused the request. Check your setlist.fm key in Connections, or try again later.";
pub const UNAVAILABLE: &str = "setlist.fm is temporarily unavailable.";

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetlistSong {
    pub name: String,
    /// 0 for the main sets, 1 for the first encore.
    pub encore: u32,
    /// Played from a recording, not performed.
    pub tape: bool,
    pub cover_of: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Setlist {
    pub venue: Option<String>,
    /// The attribution link their terms require.
    pub url: String,
    pub songs: Vec<SetlistSong>,
}

#[derive(Deserialize)]
struct Wire {
    #[serde(default)]
    setlist: Vec<WireSetlist>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSetlist {
    event_date: String,
    url: String,
    artist: Option<WireName>,
    venue: Option<WireName>,
    sets: Option<WireSets>,
}
#[derive(Deserialize)]
struct WireName {
    name: Option<String>,
    mbid: Option<String>,
}
#[derive(Deserialize)]
struct WireSets {
    #[serde(default)]
    set: Vec<WireSet>,
}
#[derive(Deserialize)]
struct WireSet {
    encore: Option<u32>,
    #[serde(default)]
    song: Vec<WireSong>,
}
#[derive(Deserialize)]
struct WireSong {
    name: Option<String>,
    #[serde(default)]
    tape: bool,
    cover: Option<WireName>,
}

fn text(value: Option<String>) -> Option<String> {
    let value: String = value?
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(300)
        .collect();
    (!value.is_empty()).then_some(value)
}

/// Comparable form: letters and digits only.
pub fn name_key(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Copy)]
pub struct Concert<'a> {
    pub artist: &'a str,
    pub musicbrainz_id: Option<&'a str>,
    pub date: NaiveDate,
}

fn parse(body: &[u8], concert: Concert<'_>) -> Result<Vec<Setlist>, &'static str> {
    let wire: Wire = serde_json::from_slice(body).map_err(|_| UNAVAILABLE)?;
    let date = concert.date.format("%d-%m-%Y").to_string();
    Ok(wire
        .setlist
        .into_iter()
        .filter(|row| row.event_date == date)
        .filter(|row| {
            let artist = row.artist.as_ref();
            match (
                concert.musicbrainz_id,
                artist.and_then(|a| a.mbid.as_deref()),
            ) {
                (Some(wanted), Some(given)) => wanted == given,
                _ => artist
                    .and_then(|a| a.name.as_deref())
                    .is_some_and(|name| name_key(name) == name_key(concert.artist)),
            }
        })
        .filter_map(|row| {
            let url = Url::parse(&row.url).ok().filter(|url| {
                url.scheme() == "https" && url.host_str() == Some("www.setlist.fm")
            })?;
            let songs = row
                .sets
                .map(|sets| sets.set)
                .unwrap_or_default()
                .into_iter()
                .flat_map(|set| {
                    let encore = set.encore.unwrap_or(0);
                    set.song.into_iter().filter_map(move |song| {
                        Some(SetlistSong {
                            name: text(song.name)?,
                            encore,
                            tape: song.tape,
                            cover_of: song.cover.and_then(|artist| text(artist.name)),
                        })
                    })
                })
                .take(MAX_SONGS)
                .collect();
            Some(Setlist {
                venue: text(row.venue.and_then(|venue| venue.name)),
                url: url.into(),
                songs,
            })
        })
        .filter(|setlist: &Setlist| !setlist.songs.is_empty())
        .take(5)
        .collect())
}

/// Whether the two venue names share a meaningful word.
pub fn same_venue(a: &str, b: &str) -> bool {
    const COMMON: &[&str] = &[
        "the",
        "hall",
        "theatre",
        "theater",
        "center",
        "centre",
        "arena",
        "club",
        "park",
        "auditorium",
        "music",
        "stadium",
        "ballroom",
        "university",
        "of",
        "at",
    ];
    let words = |value: &str| {
        value
            .split(|ch: char| !ch.is_alphanumeric())
            .map(str::to_lowercase)
            .filter(|word| !word.is_empty() && !COMMON.contains(&word.as_str()))
            .collect::<Vec<_>>()
    };
    name_key(a) == name_key(b) || words(a).iter().any(|word| words(b).contains(word))
}

/// A tape title that names no song: empty, a number, "Track 3" or a file name.
pub fn unclear(title: &str) -> bool {
    let lower = title.trim().to_lowercase();
    let key = name_key(&lower);
    let digits_only = |value: &str| value.chars().all(|ch| ch.is_ascii_digit());
    if key.is_empty() || digits_only(&key) {
        return true;
    }
    for prefix in ["untitledtrack", "untitled", "unknown", "track", "title"] {
        if key.strip_prefix(prefix).is_some_and(digits_only) {
            return true;
        }
    }
    // gd77-05-08s1t01, d1t04.flac
    let stem = lower
        .trim_end_matches(".flac")
        .trim_end_matches(".mp3")
        .trim_end_matches(".shn");
    !stem.contains(' ')
        && stem.rsplit_once('t').is_some_and(|(head, track)| {
            !track.is_empty()
                && digits_only(track)
                && head.ends_with(|ch: char| ch.is_ascii_digit())
        })
}

/// One setlist name per tape title, when count and order fit: same number of songs and every
/// clear tape name at its own position. Songs played from a recording may be on the tape or not.
pub fn names_for(titles: &[&str], setlist: &Setlist) -> Option<Vec<String>> {
    let all: Vec<_> = setlist.songs.iter().collect();
    let performed: Vec<_> = all.iter().copied().filter(|song| !song.tape).collect();
    [all, performed].into_iter().find_map(|songs| {
        let fits = songs.len() == titles.len()
            && titles
                .iter()
                .zip(&songs)
                .all(|(title, song)| unclear(title) || name_key(title) == name_key(&song.name));
        fits.then(|| songs.iter().map(|song| song.name.clone()).collect())
    })
}

type Key = (String, NaiveDate);

#[derive(Default)]
struct State {
    kept: HashMap<Key, (Instant, Vec<Setlist>)>,
    last: Option<Instant>,
    /// The refused key, so a corrected one is tried at once.
    refused: Option<(Instant, String)>,
}

#[derive(Default)]
pub struct SetlistFm {
    state: Mutex<State>,
    #[cfg(any(test, feature = "test-support"))]
    test_answer: std::sync::Mutex<Option<String>>,
}

impl SetlistFm {
    pub fn shared() -> &'static Self {
        static INSTANCE: std::sync::OnceLock<SetlistFm> = std::sync::OnceLock::new();
        INSTANCE.get_or_init(Self::default)
    }

    pub async fn setlists(
        &self,
        concert: Concert<'_>,
        key: &str,
    ) -> Result<Vec<Setlist>, &'static str> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(answer) = self.test_answer.lock().unwrap().clone() {
            return parse(answer.as_bytes(), concert);
        }
        self.setlists_with(concert, key, get).await
    }

    /// Offline tests only: every question gets this synthetic answer.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_answer(&self, answer: &str) {
        *self.test_answer.lock().unwrap() = Some(answer.to_owned());
    }

    async fn setlists_with<F, R>(
        &self,
        concert: Concert<'_>,
        key: &str,
        send: F,
    ) -> Result<Vec<Setlist>, &'static str>
    where
        F: FnOnce(Url, String) -> R,
        R: std::future::Future<Output = Result<(StatusCode, Vec<u8>), &'static str>>,
    {
        let who = concert.musicbrainz_id.unwrap_or(concert.artist);
        let cached = (who.to_owned(), concert.date);
        // Held across the request: one at a time, and equal questions share the answer.
        let mut state = self.state.lock().await;
        state.kept.retain(|_, (at, _)| at.elapsed() < KEEP);
        if let Some((_, rows)) = state.kept.get(&cached) {
            return Ok(rows.clone());
        }
        if state
            .refused
            .as_ref()
            .is_some_and(|(at, refused)| at.elapsed() < REFUSED_PAUSE && refused == key)
        {
            return Err(REFUSED);
        }
        if let Some(wait) = state
            .last
            .and_then(|last| SPACING.checked_sub(last.elapsed()))
        {
            tokio::time::sleep(wait).await;
        }
        let mut url = Url::parse(API).map_err(|_| UNAVAILABLE)?;
        url.query_pairs_mut()
            .append_pair(
                match concert.musicbrainz_id {
                    Some(_) => "artistMbid",
                    None => "artistName",
                },
                who,
            )
            .append_pair("date", &concert.date.format("%d-%m-%Y").to_string());
        state.last = Some(Instant::now());
        let (status, body) = send(url, key.to_owned()).await?;
        let rows = match status {
            StatusCode::OK => parse(&body, concert)?,
            StatusCode::NOT_FOUND => Vec::new(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                state.refused = Some((Instant::now(), key.to_owned()));
                return Err(REFUSED);
            }
            _ => return Err(UNAVAILABLE),
        };
        if state.kept.len() >= MAX_KEPT {
            state.kept.clear();
        }
        state.kept.insert(cached, (Instant::now(), rows.clone()));
        Ok(rows)
    }
}

async fn get(url: Url, key: String) -> Result<(StatusCode, Vec<u8>), &'static str> {
    // The key goes only to setlist.fm, and never into an error.
    let mut header = reqwest::header::HeaderValue::from_str(&key).map_err(|_| REFUSED)?;
    header.set_sensitive(true);
    let client = Client::builder()
        .user_agent(concat!("Burrata/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|_| UNAVAILABLE)?;
    let mut response = client
        .get(url)
        .header("x-api-key", header)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| UNAVAILABLE)?;
    let status = response.status();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
        if chunk.len() > MAX_BODY - body.len() {
            return Err(UNAVAILABLE);
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ANSWER: &str = r#"{"setlist":[
      {"eventDate":"08-05-1977","url":"https://www.setlist.fm/setlist/x/1977/barton-1.html",
       "artist":{"name":"Fixture Band"},"venue":{"name":"Barton Hall, Cornell University"},
       "sets":{"set":[{"song":[{"name":"Intro","tape":true},{"name":"First Song"},{"name":"Second Song"}]},
                       {"encore":1,"song":[{"name":"Third Song","cover":{"name":"Someone"}}]}]}},
      {"eventDate":"09-05-1977","url":"https://www.setlist.fm/setlist/x/1977/other-2.html",
       "artist":{"name":"Fixture Band"},"sets":{"set":[{"song":[{"name":"Wrong day"}]}]}}
    ],"total":2,"page":1,"itemsPerPage":20}"#;

    fn concert() -> Concert<'static> {
        Concert {
            artist: "Fixture Band",
            musicbrainz_id: None,
            date: NaiveDate::from_ymd_opt(1977, 5, 8).unwrap(),
        }
    }

    fn setlist() -> Setlist {
        parse(ANSWER.as_bytes(), concert()).unwrap().remove(0)
    }

    #[test]
    fn only_the_concert_asked_for_is_kept() {
        let rows = parse(ANSWER.as_bytes(), concert()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].songs.len(), 4);
        assert_eq!(rows[0].songs[3].encore, 1);
        assert_eq!(rows[0].songs[3].cover_of.as_deref(), Some("Someone"));
    }

    #[test]
    fn names_apply_only_when_count_and_order_fit() {
        let list = setlist();
        // The introduction played from a recording is not on this tape.
        let names = names_for(&["Track 1", "Second Song", "d1t03"], &list).unwrap();
        assert_eq!(names, ["First Song", "Second Song", "Third Song"]);
        assert_eq!(
            names_for(&["01", "02", "03", "04"], &list).unwrap()[0],
            "Intro"
        );
        assert!(names_for(&["Track 1", "Track 2"], &list).is_none());
        assert!(names_for(&["Second Song", "Track 2", "Track 3"], &list).is_none());
        assert!(same_venue("Barton Hall", "Barton Hall, Cornell University"));
        assert!(!same_venue("Music Hall", "Town Hall"));
    }

    #[test]
    fn numbers_and_file_names_are_unclear_but_song_names_are_not() {
        for title in [
            "",
            "  ",
            "07",
            "Track 3",
            "Untitled track",
            "gd77-05-08s1t01.flac",
            "d1t4",
        ] {
            assert!(unclear(title), "{title}");
        }
        for title in [
            "22",
            "Bertha",
            "Set 2 Tuning",
            "Playin' in the Band",
            "Tracks of My Tears",
        ] {
            assert_eq!(unclear(title), title == "22", "{title}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_is_kept_and_a_refusal_stops_further_requests() {
        let client = SetlistFm::default();
        let calls = AtomicUsize::new(0);
        let send = |status: StatusCode| {
            let calls = &calls;
            move |url: Url, key: String| {
                calls.fetch_add(1, Ordering::SeqCst);
                assert!(url
                    .as_str()
                    .ends_with("artistName=Fixture+Band&date=08-05-1977"));
                assert!(!url.as_str().contains(&key));
                async move { Ok((status, ANSWER.as_bytes().to_vec())) }
            }
        };
        let refused = client
            .setlists_with(concert(), "one", send(StatusCode::TOO_MANY_REQUESTS))
            .await;
        assert_eq!(refused, Err(REFUSED));
        let again = client
            .setlists_with(concert(), "one", send(StatusCode::OK))
            .await;
        assert_eq!(again, Err(REFUSED));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // A corrected key is tried; its answer is then reused.
        for _ in 0..2 {
            let rows = client
                .setlists_with(concert(), "two", send(StatusCode::OK))
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
