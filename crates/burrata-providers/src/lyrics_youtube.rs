//! Lyrics of YouTube Music's own songs, asked for only when LRCLIB has none.
//!
//! No account and no key: the public song search, the song's lyrics tab and that
//! page. A song counts only with the same title, performers (guests included) and
//! runtime, so line times never come from another recording.

use crate::lyrics::{self, ApiRecord, LyricsRequest, LyricsResponse};
use crate::playback_util::PlaybackDeadline;
use crate::youtube_music::YouTubeMusicItem;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const PROVIDER: &str = "youtubeMusic";
const BUDGET: Duration = Duration::from_secs(6);
const KEEP: Duration = Duration::from_secs(600);
const KEPT: usize = 128;
const MAX_LINES: usize = 800;

type Kept = HashMap<String, (Instant, Option<LyricsResponse>)>;
static ANSWERS: LazyLock<Mutex<Kept>> = LazyLock::new(Default::default);

/// The lyrics of the matching YouTube Music song, or `None` when there is no such
/// song, it has no lyrics or the service does not answer. Answers are kept for ten
/// minutes, for every listener; a service that did not answer is asked again.
pub async fn find(request: &LyricsRequest) -> Option<LyricsResponse> {
    if !lyrics::valid_request(request) {
        return None;
    }
    let key = lyrics::request_key(request);
    if let Ok(mut answers) = ANSWERS.lock() {
        answers.retain(|_, (at, _)| at.elapsed() < KEEP);
        if let Some((_, answer)) = answers.get(&key) {
            return answer.clone();
        }
    }
    let (answer, complete) = ask(request).await.ok()?;
    if !complete {
        return answer;
    }
    if let Ok(mut answers) = ANSWERS.lock() {
        if answers.len() >= KEPT {
            if let Some(old) = answers.keys().next().cloned() {
                answers.remove(&old);
            }
        }
        answers.insert(key, (Instant::now(), answer.clone()));
    }
    answer
}

/// The answer, and whether every page asked for came: text without times because the
/// timed page failed is shown but not kept.
async fn ask(request: &LyricsRequest) -> Result<(Option<LyricsResponse>, bool), String> {
    let (_running, cancel) = tokio::sync::watch::channel(false);
    let deadline = PlaybackDeadline::after(BUDGET);
    let query = format!(
        "{} {}",
        request.artist_name.trim(),
        request.track_name.trim()
    );
    let songs =
        crate::youtube_music::search_playback_candidates(&query, 10, cancel.clone(), deadline)
            .await?;
    let Some((song, same_recording)) = pick(request, &songs) else {
        return Ok((None, true));
    };
    let Some(tab) = crate::youtube_music::lyrics_tab(&song.id, cancel.clone(), deadline).await?
    else {
        return Ok((None, true));
    };
    let mut complete = true;
    if same_recording {
        let page = crate::youtube_music::lyrics_page(&tab, true, cancel.clone(), deadline).await;
        complete = page.is_ok();
        if let Some(timed) = page.ok().as_ref().and_then(timed_lines) {
            return Ok((
                document(request, record(song, Some(timed), None), true),
                true,
            ));
        }
    }
    let page = crate::youtube_music::lyrics_page(&tab, false, cancel, deadline).await?;
    let found = plain_text(&page)
        .and_then(|text| document(request, record(song, None, Some(text)), same_recording));
    Ok((found, complete))
}

/// The song that is the requested recording, else one by the same performers with a
/// nearby runtime, whose text may be shown without times.
fn pick<'a>(
    request: &LyricsRequest,
    songs: &'a [YouTubeMusicItem],
) -> Option<(&'a YouTubeMusicItem, bool)> {
    let wanted = with_guests(&request.track_name, &request.artist_name);
    let request = LyricsRequest {
        track_name: wanted.0,
        artist_name: wanted.1,
        ..request.clone()
    };
    let best = |same: fn(&LyricsRequest, &ApiRecord) -> bool| {
        songs
            .iter()
            .filter_map(|song| {
                let mut record = record(song, None, None);
                (record.track_name, record.artist_name) =
                    with_guests(&song.title, &record.artist_name);
                same(&request, &record).then(|| (song, lyrics::record_score(&request, &record)))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(song, _)| song)
    };
    best(same_recording)
        .map(|song| (song, true))
        .or_else(|| best(lyrics::plain_text_record_matches).map(|song| (song, false)))
}

/// Same title and runtime, and the same performers with guests counted. A library often
/// names only the lead artist: then the album has to agree instead.
fn same_recording(request: &LyricsRequest, record: &ApiRecord) -> bool {
    let same_album = || {
        request
            .album_name
            .as_deref()
            .zip(record.album_name.as_deref())
            .is_some_and(|(a, b)| {
                let a = crate::matching::normalize(a);
                !a.is_empty() && a == crate::matching::normalize(b)
            })
    };
    (record.duration - request.duration_seconds).abs() <= 2.0
        && lyrics::title_matches(request, &record.track_name)
        && (lyrics::any_spelling(
            &request.artist_name,
            &record.artist_name,
            lyrics::complete_artist_credit_matches,
        ) || same_album()
            && lyrics::any_spelling(&request.artist_name, &record.artist_name, lead_and_guests))
}

/// Both name the same lead artist and one names nobody the other leaves out.
fn lead_and_guests(a: &str, b: &str) -> bool {
    let names = |value: &str| {
        lyrics::artist_credit_components(value)
            .iter()
            .map(|name| crate::matching::normalize(name))
            .collect::<Vec<_>>()
    };
    let (a, b) = (names(a), names(b));
    a.first().is_some_and(|lead| b.first() == Some(lead))
        && (a.iter().all(|name| b.contains(name)) || b.iter().all(|name| a.contains(name)))
}

/// The title without its guests, and the performers with them.
fn with_guests(title: &str, artist: &str) -> (String, String) {
    let plain = without_guests(title);
    let rest = &title[plain.len()..];
    let guests = rest
        .trim_start_matches([' ', '(', '['])
        .split_once(' ')
        .map(|(_, names)| names.trim().trim_end_matches([')', ']']).trim())
        .filter(|names| !names.is_empty());
    (
        plain.to_owned(),
        guests.map_or_else(|| artist.to_owned(), |names| format!("{artist}, {names}")),
    )
}

/// YouTube Music writes guests into the title: "Get Lucky (feat. Pharrell Williams)".
fn without_guests(title: &str) -> &str {
    let lower = title.to_ascii_lowercase();
    [" (feat. ", " (ft. ", " (featuring ", " [feat. ", " [ft. "]
        .iter()
        .filter_map(|mark| lower.find(mark))
        .filter(|at| {
            *at > 0
                && title[*at..]
                    .trim_end()
                    .strip_suffix([')', ']'])
                    .is_some_and(|inside| !inside.contains([')', ']']))
        })
        .min()
        .map_or(title, |at| &title[..at])
}

fn record(song: &YouTubeMusicItem, timed: Option<String>, plain: Option<String>) -> ApiRecord {
    ApiRecord {
        track_name: without_guests(&song.title).to_owned(),
        artist_name: song.artist.clone().unwrap_or_default(),
        album_name: song.album.clone(),
        duration: song.duration_seconds.unwrap_or(f64::NAN),
        instrumental: false,
        synced_lyrics: timed,
        plain_lyrics: plain,
    }
}

fn document(
    request: &LyricsRequest,
    record: ApiRecord,
    same_recording: bool,
) -> Option<LyricsResponse> {
    let mut result = if same_recording {
        // `pick` compared the names with their guests; here only the text is read.
        let chosen = LyricsRequest {
            track_name: record.track_name.clone(),
            artist_name: record.artist_name.clone(),
            album_name: record.album_name.clone(),
            duration_seconds: record.duration,
        };
        let mut result = lyrics::classify_record(&chosen, record);
        if let Some(matched) = result.matched.as_mut() {
            matched.duration_delta_seconds =
                (matched.duration_seconds - request.duration_seconds).abs();
        }
        result
    } else {
        lyrics::untimed_record(request, record)
    };
    result.provider = PROVIDER;
    matches!(result.status.as_str(), "synced" | "unsynced").then_some(result)
}

fn find_all<'a>(value: &'a Value, key: &str, found: &mut Vec<&'a Value>) {
    match value {
        Value::Object(object) => {
            for (name, child) in object {
                if name == key {
                    found.push(child);
                }
                find_all(child, key, found);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| find_all(item, key, found)),
        _ => {}
    }
}

pub(crate) fn tab_id(body: &Value) -> Option<String> {
    let mut ids = Vec::new();
    find_all(body, "browseId", &mut ids);
    ids.into_iter()
        .filter_map(Value::as_str)
        .find(|id| {
            id.starts_with("MPLY")
                && id.len() <= 80
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        .map(str::to_owned)
}

/// The page's lines as LRC text, or `None` unless every line has a time.
fn timed_lines(page: &Value) -> Option<String> {
    let mut found = Vec::new();
    find_all(page, "timedLyricsData", &mut found);
    let rows = found.into_iter().find_map(Value::as_array)?;
    let mut lines = Vec::new();
    for row in rows.iter().take(MAX_LINES) {
        let start = &row["cueRange"]["startTimeMilliseconds"];
        let start = start
            .as_u64()
            .or_else(|| start.as_str()?.parse::<u64>().ok())?;
        let text = row["lyricLine"].as_str()?.trim();
        if text.is_empty() || text == "\u{266a}" {
            continue;
        }
        lines.push(format!(
            "[{:02}:{:02}.{:03}]{}",
            start / 60_000,
            start / 1000 % 60,
            start % 1000,
            text.replace(['\r', '\n'], " ")
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn plain_text(page: &Value) -> Option<String> {
    let mut found = Vec::new();
    find_all(page, "musicDescriptionShelfRenderer", &mut found);
    let text = found.into_iter().find_map(|shelf| {
        Some(
            shelf["description"]["runs"]
                .as_array()?
                .iter()
                .filter_map(|run| run["text"].as_str())
                .collect::<String>(),
        )
    })?;
    let text = text.replace("\r\n", "\n");
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(title: &str, artist: &str, duration: f64) -> LyricsRequest {
        LyricsRequest {
            track_name: title.into(),
            artist_name: artist.into(),
            album_name: None,
            duration_seconds: duration,
        }
    }

    fn song(id: &str, title: &str, artist: &str, duration: f64) -> YouTubeMusicItem {
        serde_json::from_value(json!({
            "id": id, "title": title, "artist": artist, "album": "Album",
            "durationSeconds": duration, "url": "", "artworkUrl": null, "isrc": null
        }))
        .unwrap()
    }

    #[test]
    fn only_the_requested_recording_gives_line_times() {
        let songs = [
            song("other-artist", "Song", "Someone Else", 200.),
            song("live", "Song (Live)", "Singer", 200.),
            song("longer", "Song", "Singer", 206.),
            song("near", "Song", "Singer", 201.5),
            song("same", "Song", "Singer", 200.),
        ];
        let wanted = request("Song", "Singer", 200.);
        let (found, same) = pick(&wanted, &songs).unwrap();
        assert_eq!((found.id.as_str(), same), ("same", true));
        let timed = record(found, Some("[00:01.500]One\n[00:03.000]Two".into()), None);
        let result = document(&wanted, timed, same).unwrap();
        assert_eq!(
            (result.status.as_str(), result.provider),
            ("synced", PROVIDER)
        );
        assert_eq!(result.lines.unwrap()[0].time_seconds, Some(1.5));

        // Another runtime of the same song and performers: its words, never its times.
        let (found, same) = pick(&wanted, &songs[..3]).unwrap();
        assert_eq!((found.id.as_str(), same), ("longer", false));
        let result = document(&wanted, record(found, None, Some("One\nTwo".into())), same).unwrap();
        assert_eq!(result.status, "unsynced");
        assert_eq!(result.matched.unwrap().duration_delta_seconds, 6.);
        assert!(result
            .lines
            .unwrap()
            .iter()
            .all(|line| line.time_seconds.is_none()));

        assert!(pick(&wanted, &songs[..2]).is_none());
        assert!(pick(&request("Song", "Singer", 120.), &songs).is_none());
    }

    #[test]
    fn guests_count_as_performers_wherever_they_are_written() {
        let with_b = [song("b", "Song (feat. B)", "A", 200.)];
        let both = [song("b", "Song", "A, B", 200.)];
        // The same performers, in the title or in the credit.
        for wanted in [
            request("Song (feat. B)", "A", 200.),
            request("Song", "A feat. B", 200.),
        ] {
            assert!(pick(&wanted, &with_b).unwrap().1);
            assert!(pick(&wanted, &both).unwrap().1);
        }
        // A's own song is another recording, even at the same length.
        assert!(pick(&request("Song", "A", 200.), &with_b).is_none());
        assert!(pick(
            &request("Song (feat. B)", "A", 200.),
            &[song("solo", "Song", "A", 200.)]
        )
        .is_none());
        // A library that names only the lead artist: the album decides.
        let mut lead_only = request("Song", "A", 200.);
        lead_only.album_name = Some("Album".into());
        assert!(pick(&lead_only, &both).unwrap().1);
        lead_only.album_name = Some("Another".into());
        assert!(pick(&lead_only, &both).is_none());
        let mut other = request("Song", "A, C", 200.);
        other.album_name = Some("Album".into());
        assert!(pick(&other, &both).is_none());
        assert_eq!(
            with_guests("Song (featuring B & C)", "A"),
            ("Song".into(), "A, B & C".into())
        );
    }

    #[test]
    fn a_song_without_a_known_runtime_is_no_match() {
        let mut unknown = song("a", "Song", "Singer", 200.);
        unknown.duration_seconds = None;
        assert!(pick(&request("Song", "Singer", 200.), &[unknown]).is_none());
    }

    #[test]
    fn guests_are_dropped_only_from_the_end_of_a_title() {
        assert_eq!(
            without_guests("Get Lucky (feat. Pharrell Williams)"),
            "Get Lucky"
        );
        assert_eq!(without_guests("Song [ft. B]"), "Song");
        assert_eq!(
            without_guests("Song (feat. B) (Remix)"),
            "Song (feat. B) (Remix)"
        );
        assert_eq!(without_guests("Defeat. (Live)"), "Defeat. (Live)");
        assert_eq!(without_guests("고추잠자리 (Feat. 나)"), "고추잠자리");
    }

    #[test]
    fn reads_the_tab_the_timed_lines_and_the_plain_text() {
        assert_eq!(
            tab_id(&json!({"tabs":[{"browseId":"MPREb_x"},{"a":{"browseId":"MPLYt_K8qWM-1"}}]})),
            Some("MPLYt_K8qWM-1".into())
        );
        assert_eq!(tab_id(&json!({"browseId":"MPLY/../x"})), None);
        let row = |start: Value, text: &str| json!({"lyricLine":text,"cueRange":{"startTimeMilliseconds":start}});
        let page = json!({"model":{"timedLyricsData":[
            row(json!("0"), "\u{266a}"), row(json!("61050"), "One"), row(json!(125000), "[Two]")
        ]}});
        assert_eq!(
            timed_lines(&page).unwrap(),
            "[01:01.050]One\n[02:05.000][Two]"
        );
        let parsed = lyrics::parse_lrc(&timed_lines(&page).unwrap());
        assert_eq!(parsed[0].time_seconds, Some(61.05));
        assert_eq!(parsed[1].text, "[Two]");
        assert!(timed_lines(&json!({"timedLyricsData":[row(json!(null), "One")]})).is_none());
        assert!(timed_lines(&json!({"messageRenderer":{}})).is_none());
        let plain = json!({"musicDescriptionShelfRenderer":{"description":{"runs":[{"text":"One\r\n"},{"text":"Two"}]}}});
        assert_eq!(plain_text(&plain).unwrap(), "One\nTwo");
        assert!(
            plain_text(&json!({"musicDescriptionShelfRenderer":{"description":{"runs":[]}}}))
                .is_none()
        );
    }

    #[tokio::test]
    #[ignore = "live YouTube Music lookup; sends one song name"]
    async fn live_timed_lyrics() {
        let result = find(&request(
            "Get Lucky (feat. Pharrell Williams and Nile Rodgers)",
            "Daft Punk",
            370.,
        ))
        .await
        .unwrap();
        println!(
            "{} {} lines",
            result.status,
            result.lines.as_ref().unwrap().len()
        );
        assert_eq!(result.status, "synced");
    }
}
