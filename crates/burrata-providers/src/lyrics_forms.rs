//! Other ways to write a song's name, asked when the names as written found nothing:
//! accents, apostrophes, joined or split words, upload wording such as "(Official Video)",
//! and the performer written into the title.
//!
//! Only a record of the same performer is taken here. Its line times need the same
//! length and the same kind of version; otherwise its words are shown without times.

use crate::lyrics::{self, ApiRecord, LyricsRequest, LyricsResponse};
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;
use url::Url;

/// Searches asked at once.
const QUERIES: usize = 5;

const VERSION: &str =
    r"\b(?:live|remix|acoustic|instrumental|karaoke|demo|sped|slowed|reprise|unplugged)\b";
const UPLOAD: &str = r"remaster|official|video|audio|lyric|\bhd\b|\b4k\b|visuali[sz]er|\b(?:19|20)\d\d\b|\bfeat\b|\bft\b|\bfrom\b|soundtrack|\bmono\b|stereo|version|\bedit\b|\bmix\b|bonus|explicit|\bsingle\b|anniversary|deluxe";

static VERSIONS: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i){VERSION}")).unwrap());
static BRACKETED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)[(\[{{【][^)\]}}】]*(?:{UPLOAD}|{VERSION})[^)\]}}】]*[)\]}}】]"
    ))
    .unwrap()
});
static DASHED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)\s[-–—|]\s[^-–—|]*(?:{UPLOAD}|{VERSION})[^-–—|]*$"
    ))
    .unwrap()
});
static EXTRAS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s(?:feat\.|ft\.|featuring)\s.*$|\.(?:mp3|flac|m4a|opus)$|^\s*\d{1,2}\s*[-._)]\s+",
    )
    .unwrap()
});
static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s[-–—|]\s").unwrap());

/// The title without upload wording and version labels.
pub(crate) fn clean_title(title: &str) -> String {
    let text = BRACKETED.replace_all(title, " ");
    let text = DASHED.replace(&text, " ");
    let text = EXTRAS.replace_all(&text, " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        title.trim().to_owned()
    } else {
        text
    }
}

/// Words compared without case, punctuation and Latin, Greek or Cyrillic accents.
/// Marks of other scripts carry the sound and are kept.
pub(crate) fn words(text: &str) -> Vec<String> {
    let plain: String = DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&text.to_lowercase())
        .chars()
        .filter(|c| !matches!(c, '\u{300}'..='\u{36f}' | '\'' | '’' | '´' | '`'))
        .collect();
    let mut folded = String::with_capacity(plain.len());
    for c in ComposingNormalizerBorrowed::new_nfc()
        .normalize(&plain)
        .chars()
    {
        match c {
            '&' => folded.push_str(" and "),
            'ø' => folded.push('o'),
            'æ' => folded.push_str("ae"),
            'œ' => folded.push_str("oe"),
            'ß' => folded.push_str("ss"),
            'ł' => folded.push('l'),
            'đ' => folded.push('d'),
            c => folded.push(c),
        }
    }
    crate::matching::normalize(&folded)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Equal for names that differ only in how their words are joined.
pub(crate) fn compact(text: &str) -> String {
    words(text).concat()
}

/// Whether a record's title names the requested song, however it is written.
pub(crate) fn same_title(request_title: &str, record_title: &str) -> bool {
    let wanted = compact(&clean_title(request_title));
    !wanted.is_empty()
        && (compact(&clean_title(record_title)) == wanted || compact(record_title) == wanted)
}

/// The performer credit as a whole and each name in it.
fn names(artist: &str) -> Vec<String> {
    let mut names = vec![artist.to_owned()];
    names.extend(lyrics::artist_credit_components(
        &artist.replace([';', '/', '·'], ","),
    ));
    names
}

/// One side names the other: "Spinetta" and "Spinetta y los Socios del Desierto".
pub(crate) fn same_performer(a: &str, b: &str) -> bool {
    let within = |short: &str, long: &str| {
        let short = words(short);
        let long = words(long);
        let enough = short == long || short.concat().chars().count() >= 6;
        !short.is_empty() && enough && long.windows(short.len()).any(|part| part == short)
    };
    names(a).iter().any(|name| within(name, b)) || names(b).iter().any(|name| within(name, a))
}

/// (title, performer) readings of the request, the likeliest first.
fn readings(request: &LyricsRequest) -> Vec<(String, String)> {
    let title = clean_title(&request.track_name);
    let artist = request.artist_name.trim().to_owned();
    let mut readings = vec![(title.clone(), artist.clone())];
    let parts = SPLIT.splitn(&title, 2).collect::<Vec<_>>();
    if let [first, second] = parts[..] {
        let pair = |title: &str, artist: &str| (title.trim().to_owned(), artist.trim().to_owned());
        if same_performer(first, &artist) {
            readings.insert(0, pair(second, &artist));
        } else if same_performer(second, &artist) {
            readings.insert(0, pair(first, &artist));
        } else {
            readings.push(pair(second, first));
        }
    }
    readings
}

/// The first two words of a longer title find it when a later word is split differently.
pub(crate) fn leading_words(title: &str) -> Option<String> {
    let title = clean_title(title);
    let words = title.split_whitespace().collect::<Vec<_>>();
    (words.len() >= 3).then(|| words[..2].join(" "))
}

type Query = Vec<(&'static str, String)>;

fn queries(request: &LyricsRequest) -> Vec<Query> {
    let readings = readings(request);
    let (title, artist) = readings[0].clone();
    let lead = lyrics::artist_credit_components(&artist)
        .into_iter()
        .next()
        .unwrap_or(artist);
    let mut queries = vec![
        vec![("q", format!("{title} {lead}"))],
        vec![("q", title.clone())],
    ];
    if let Some(words) = leading_words(&title) {
        queries.push(vec![("q", words)]);
    }
    queries.push(vec![("q", lead.clone())]);
    if let Some((title, artist)) = readings.get(1) {
        queries.push(vec![
            ("track_name", title.clone()),
            ("artist_name", artist.clone()),
        ]);
    } else if let Some((_, part)) = title.split_once(':') {
        queries.push(vec![("q", format!("{} {lead}", part.trim()))]);
    }
    queries.truncate(QUERIES);
    queries
}

fn versions(text: &str) -> BTreeSet<String> {
    VERSIONS
        .find_iter(text)
        .map(|found| found.as_str().to_lowercase())
        .collect()
}

/// The best record of the same song and performer, or nothing.
pub(crate) fn accept(request: &LyricsRequest, records: Vec<ApiRecord>) -> Option<LyricsResponse> {
    let asked = versions(&request.track_name);
    if asked.contains("instrumental") || asked.contains("karaoke") {
        return None;
    }
    let readings = readings(request);
    let same = records
        .into_iter()
        .filter(|record| {
            record.duration.is_finite()
                && readings.iter().any(|(title, artist)| {
                    same_title(title, &record.track_name)
                        && same_performer(artist, &record.artist_name)
                })
        })
        .collect::<Vec<_>>();
    let apart = |record: &ApiRecord| (record.duration - request.duration_seconds).abs();
    // A record that says this recording has no words outweighs words found for another one.
    if same
        .iter()
        .any(|record| record.instrumental && apart(record) <= 2.)
    {
        return None;
    }
    let text = |text: &Option<String>| text.as_ref().is_some_and(|text| !text.trim().is_empty());
    let timed = |record: &ApiRecord| {
        apart(record) <= 2.
            && text(&record.synced_lyrics)
            && versions(&format!(
                "{} {}",
                record.track_name,
                record.album_name.as_deref().unwrap_or_default()
            )) == asked
    };
    let best = same
        .into_iter()
        .filter(|record| {
            !record.instrumental && (text(&record.synced_lyrics) || text(&record.plain_lyrics))
        })
        .min_by(|a, b| {
            (!timed(a))
                .cmp(&!timed(b))
                .then_with(|| apart(a).total_cmp(&apart(b)))
        })?;
    let result = if timed(&best) {
        let chosen = LyricsRequest {
            track_name: best.track_name.clone(),
            artist_name: best.artist_name.clone(),
            album_name: best.album_name.clone(),
            duration_seconds: best.duration,
        };
        let delta = apart(&best);
        let mut result = lyrics::classify_record(&chosen, best);
        if let Some(matched) = result.matched.as_mut() {
            matched.duration_delta_seconds = delta;
        }
        result
    } else {
        lyrics::untimed_record(request, best)
    };
    matches!(result.status.as_str(), "synced" | "unsynced").then_some(result)
}

/// The other spellings, asked together. `None` when none of them found this song.
pub(crate) async fn search(
    client: &reqwest::Client,
    endpoint: &Url,
    request: &LyricsRequest,
) -> Option<LyricsResponse> {
    let pages = futures_util::future::join_all(queries(request).into_iter().map(|query| {
        let mut url = endpoint.clone();
        for (field, value) in &query {
            url.query_pairs_mut().append_pair(field, value.trim());
        }
        async move {
            let mut reply = client.get(url).send().await.ok()?;
            if !reply.status().is_success() {
                return None;
            }
            let bytes = lyrics::read_bounded_body_limit(&mut reply, 1024 * 1024).await?;
            serde_json::from_slice::<Vec<Value>>(&bytes).ok()
        }
    }))
    .await;
    let mut records = HashMap::new();
    for (index, row) in pages.into_iter().flatten().flatten().take(500).enumerate() {
        let id = row["id"].as_u64().unwrap_or(u64::MAX - index as u64);
        if let Ok(record) = serde_json::from_value::<ApiRecord>(row) {
            records.entry(id).or_insert(record);
        }
    }
    let mut records = records.into_iter().collect::<Vec<_>>();
    records.sort_by_key(|(id, _)| *id);
    accept(
        request,
        records.into_iter().map(|(_, record)| record).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(title: &str, artist: &str, seconds: f64) -> LyricsRequest {
        LyricsRequest {
            track_name: title.into(),
            artist_name: artist.into(),
            album_name: None,
            duration_seconds: seconds,
        }
    }

    fn record(title: &str, artist: &str, seconds: f64) -> ApiRecord {
        ApiRecord {
            track_name: title.into(),
            artist_name: artist.into(),
            album_name: None,
            duration: seconds,
            instrumental: false,
            synced_lyrics: Some("[00:01.00]Line".into()),
            plain_lyrics: Some("Line".into()),
        }
    }

    fn found(request: &LyricsRequest, record: ApiRecord) -> Option<String> {
        accept(request, vec![record]).map(|found| found.status)
    }

    #[test]
    fn accents_apostrophes_joined_words_and_upload_wording_still_name_the_song() {
        for (ours, theirs) in [
            ("Hälsa dem därhemma", "Halsa dem dar hemma"),
            ("Don't Stop", "Dont Stop"),
            ("Song (Official Video) [HD]", "Song"),
            ("Song - 2011 Remaster", "Song"),
            ("01 - Song.mp3", "Song"),
        ] {
            assert!(same_title(ours, theirs), "{ours} / {theirs}");
        }
        assert!(!same_title("Song", "Song Two"));
        // A Japanese voicing mark is part of the word, not an accent.
        assert!(!same_title("かき", "がき"));
    }

    #[test]
    fn times_need_the_same_length_and_version() {
        let studio = request("Song", "Performer", 200.);
        assert_eq!(
            found(&studio, record("Song", "Performer", 201.)).as_deref(),
            Some("synced")
        );
        assert_eq!(
            found(&studio, record("Song", "Performer", 150.)).as_deref(),
            Some("unsynced")
        );
        let live = request("Song (Live at the Hall)", "Performer", 200.);
        assert_eq!(
            found(&live, record("Song", "Performer", 200.)).as_deref(),
            Some("unsynced")
        );
    }

    #[test]
    fn the_performer_may_be_written_into_the_title_or_be_part_of_a_longer_credit() {
        let upload = request("Performer - Song (Official Video)", "Some Channel", 200.);
        assert!(found(&upload, record("Song", "Performer", 200.)).is_some());
        let band = request("Song", "Spinetta", 200.);
        assert!(found(&band, record("Song", "Spinetta y los Socios", 200.)).is_some());
        assert!(found(&band, record("Song", "Somebody Else", 200.)).is_none());
    }

    #[test]
    fn instrumentals_get_no_words() {
        let mut silent = record("Song", "Performer", 200.);
        silent.instrumental = true;
        let asked = request("Song", "Performer", 200.);
        assert!(accept(&asked, vec![silent, record("Song", "Performer", 150.)]).is_none());
        let karaoke = request("Song (Karaoke)", "Performer", 200.);
        assert!(found(&karaoke, record("Song", "Performer", 200.)).is_none());
    }

    #[test]
    fn a_long_title_is_also_asked_by_its_first_two_words() {
        let asked = queries(&request("Hälsa dem därhemma", "Lapp-Lisa", 184.));
        assert!(asked.contains(&vec![("q", "Hälsa dem".to_owned())]));
        assert!(asked.len() <= QUERIES);
    }

    /// LRCLIB knows no such recording and finds this one only by its first two words.
    #[tokio::test]
    async fn a_differently_joined_title_is_found_when_the_names_as_written_are_not() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut bytes = [0u8; 4096];
                    let count = socket.read(&mut bytes).await.unwrap();
                    let asked = String::from_utf8_lossy(&bytes[..count]);
                    let (status, body) = if asked.starts_with("GET /get?") {
                        ("404 Not Found", "{}".to_owned())
                    } else if asked.starts_with("GET /search?q=H%C3%A4lsa+dem ") {
                        let row = serde_json::json!([{"id": 1, "trackName": "Hälsa dem där hemma",
                            "artistName": "Lapp-Lisa", "albumName": null, "duration": 139.0,
                            "instrumental": false, "plainLyrics": "Line", "syncedLyrics": null}]);
                        ("200 OK", row.to_string())
                    } else {
                        ("200 OK", "[]".to_owned())
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(reply.as_bytes()).await.unwrap();
                });
            }
        });
        let endpoints = (
            Url::parse(&format!("http://{address}/get")).unwrap(),
            Url::parse(&format!("http://{address}/search")).unwrap(),
        );
        let found = lyrics::TEST_ENDPOINTS
            .scope(
                endpoints,
                lyrics::get_current_track_lyrics(request("Hälsa dem därhemma", "Lapp-Lisa", 184.)),
            )
            .await;
        server.abort();
        assert_eq!(found.status, "unsynced");
        assert_eq!(found.plain_lyrics.as_deref(), Some("Line"));
    }
}
