//! One exact country comparison against a shared, bounded Shazam worldwide snapshot.

use chrono::NaiveDate;
use icu_normalizer::ComposingNormalizerBorrowed;
use reqwest::{redirect::Policy, Client, Url};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Semaphore};

const COUNTRIES: &str =
    include_str!("../../burrata-service/data/regional-song-chart-countries.json");
const SOURCE: &str = "https://www.shazam.com";
const ROWS: usize = 200;
const WINDOW: &str = " [performance over the past 7 days]";
const TTL: Duration = Duration::from_secs(3600);
const MAX_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartError {
    UnsupportedCountry,
    Unavailable,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionalSongChart {
    country_code: String,
    as_of: NaiveDate,
    window_days: u8,
    country_url: String,
    world_url: String,
    /// False when the worldwide chart was not asked for or could not be used: no song has a worldwide rank then.
    world_available: bool,
    entries: Vec<RegionalSong>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RegionalSong {
    rank: u16,
    artist: String,
    title: String,
    world_rank: Option<u16>,
    comparison: Comparison,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Comparison {
    Matched,
    Unmatched,
    Ambiguous,
}

struct Chart {
    date: NaiveDate,
    songs: Vec<Song>,
}

struct Song {
    rank: u16,
    artist: String,
    title: String,
}

struct ChartDirectory {
    countries: HashMap<String, String>,
    cache: HashMap<String, Mutex<Option<CachedChart>>>,
}

struct CachedChart {
    stored_at: Instant,
    chart: Arc<Chart>,
}

fn directory() -> &'static ChartDirectory {
    static DIRECTORY: OnceLock<ChartDirectory> = OnceLock::new();
    DIRECTORY.get_or_init(|| {
        let countries: HashMap<String, String> =
            serde_json::from_str(COUNTRIES).expect("valid pinned chart country map");
        let cache = countries
            .values()
            .cloned()
            .chain(std::iter::once("world".into()))
            .map(|slug| (slug, Mutex::new(None)))
            .collect();
        ChartDirectory { countries, cache }
    })
}

fn safe_slug(slug: &str) -> bool {
    slug == "t%C3%BCrkiye"
        || (!slug.is_empty()
            && slug
                .split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase())))
}

fn chart_url(slug: &str) -> String {
    format!("{SOURCE}/charts/top-200/{slug}")
}

/// The country's Top 200, with worldwide ranks when `world_ranks` asks for them.
pub async fn regional_song_chart(
    country_code: &str,
    world_ranks: bool,
) -> Result<RegionalSongChart, ChartError> {
    let slug = directory()
        .countries
        .get(country_code)
        .filter(|slug| safe_slug(slug))
        .ok_or(ChartError::UnsupportedCountry)?;
    // The country's list is the result; the worldwide chart only adds ranks to it.
    let limit = Duration::from_secs(11);
    let (country, world) = tokio::join!(tokio::time::timeout(limit, load_chart(slug)), async {
        match world_ranks {
            true => tokio::time::timeout(limit, load_chart("world"))
                .await
                .ok()
                .and_then(Result::ok),
            false => None,
        }
    });
    let country = country.map_err(|_| ChartError::Unavailable)??;
    Ok(compare(country_code, slug, &country, world.as_deref()))
}

async fn load_chart(slug: &str) -> Result<Arc<Chart>, ChartError> {
    static IN_FLIGHT: Semaphore = Semaphore::const_new(4);
    static CLIENT: OnceLock<Client> = OnceLock::new();
    let slot = directory().cache.get(slug).ok_or(ChartError::Unavailable)?;
    let mut cached = slot.lock().await;
    if let Some(cached) = cached
        .as_ref()
        .filter(|item| item.stored_at.elapsed() < TTL)
    {
        return Ok(cached.chart.clone());
    }
    let _permit = IN_FLIGHT
        .try_acquire()
        .map_err(|_| ChartError::Unavailable)?;
    let client = match CLIENT.get() {
        Some(client) => client,
        None => {
            let client = Client::builder()
                .timeout(Duration::from_secs(8))
                .redirect(Policy::none())
                .user_agent("Burrata/0.1 (public song charts)")
                .build()
                .map_err(|_| ChartError::Unavailable)?;
            let _ = CLIENT.set(client);
            CLIENT.get().ok_or(ChartError::Unavailable)?
        }
    };
    let url = Url::parse(&format!("{SOURCE}/services/charts/csv/top-200/{slug}"))
        .map_err(|_| ChartError::Unavailable)?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "text/csv")
        .send()
        .await
        .map_err(|_| ChartError::Unavailable)?;
    if !response.status().is_success() {
        return Err(ChartError::Unavailable);
    }
    let bytes = crate::collection_sources::read_source_body(response, MAX_BYTES)
        .await
        .map_err(|_| ChartError::Unavailable)?;
    let parsed = parse_chart(std::str::from_utf8(&bytes).map_err(|_| ChartError::Unavailable)?)?;
    let chart = Arc::new(parsed);
    *cached = Some(CachedChart {
        stored_at: Instant::now(),
        chart: chart.clone(),
    });
    Ok(chart)
}

/// CSV's decoder accepts some stray quotes. Enforce balanced RFC-style fields before decoding.
fn valid_csv_line(line: &str) -> bool {
    if line.contains('\r') {
        return false;
    }
    let mut bytes = line.bytes().peekable();
    loop {
        if bytes.peek() == Some(&b'"') {
            bytes.next();
            loop {
                match bytes.next() {
                    Some(b'"') if bytes.peek() == Some(&b'"') => {
                        bytes.next();
                    }
                    Some(b'"') => break,
                    Some(_) => {}
                    None => return false,
                }
            }
        } else {
            while bytes.peek().is_some_and(|&byte| byte != b',') {
                if bytes.next() == Some(b'"') {
                    return false;
                }
            }
        }
        match bytes.next() {
            Some(b',') => {}
            None => return true,
            Some(_) => return false,
        }
    }
}

fn parse_chart(body: &str) -> Result<Chart, ChartError> {
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    if !body.lines().all(valid_csv_line) {
        return Err(ChartError::Unavailable);
    }
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(body.as_bytes());
    let mut rows = reader.records();
    let description = rows
        .next()
        .and_then(Result::ok)
        .filter(|row| row.len() == 1)
        .ok_or(ChartError::Unavailable)?;
    let date_text = description
        .get(0)
        .and_then(|description| description.strip_suffix(WINDOW))
        .ok_or(ChartError::Unavailable)?;
    let date = NaiveDate::parse_from_str(date_text, "%A, %d %B %Y")
        .ok()
        .filter(|date| date.format("%A, %-d %B %Y").to_string() == date_text)
        .ok_or(ChartError::Unavailable)?;
    let header = rows
        .next()
        .and_then(Result::ok)
        .ok_or(ChartError::Unavailable)?;
    if !header.iter().eq(["Rank", "Artist", "Title"]) {
        return Err(ChartError::Unavailable);
    }
    let mut songs = Vec::with_capacity(ROWS);
    let mut ranks = [false; ROWS];
    for row in rows {
        let row = row.map_err(|_| ChartError::Unavailable)?;
        if row.len() != 3 || songs.len() == ROWS {
            return Err(ChartError::Unavailable);
        }
        let rank = row[0]
            .parse::<u16>()
            .ok()
            .filter(|&rank| (1..=ROWS as u16).contains(&rank))
            .ok_or(ChartError::Unavailable)?;
        if std::mem::replace(&mut ranks[usize::from(rank - 1)], true) {
            return Err(ChartError::Unavailable);
        }
        let text = |field: &str| {
            let field = field.trim();
            (!field.is_empty()
                && field.chars().count() <= 350
                && !field.chars().any(char::is_control))
            .then(|| field.to_owned())
            .ok_or(ChartError::Unavailable)
        };
        songs.push(Song {
            rank,
            artist: text(&row[1])?,
            title: text(&row[2])?,
        });
    }
    if songs.len() != ROWS {
        return Err(ChartError::Unavailable);
    }
    songs.sort_unstable_by_key(|song| song.rank);
    Ok(Chart { date, songs })
}

fn identity(song: &Song) -> (String, String) {
    let normalize = |text: &str| {
        ComposingNormalizerBorrowed::new_nfc()
            .normalize(
                &text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase(),
            )
            .into_owned()
    };
    (normalize(&song.artist), normalize(&song.title))
}

fn distinct_ranks(chart: &Chart) -> HashMap<(String, String), Option<u16>> {
    let mut ranks = HashMap::new();
    for song in &chart.songs {
        ranks
            .entry(identity(song))
            .and_modify(|rank| *rank = None)
            .or_insert(Some(song.rank));
    }
    ranks
}

fn compare(
    country_code: &str,
    slug: &str,
    country: &Chart,
    world: Option<&Chart>,
) -> RegionalSongChart {
    // Without a worldwide chart of the same week no song gets a worldwide rank.
    let world = world.filter(|world| world.date == country.date);
    let country_keys = distinct_ranks(country);
    let world_keys = world.map(distinct_ranks).unwrap_or_default();
    let entries = country
        .songs
        .iter()
        .map(|song| {
            let key = identity(song);
            let (world_rank, comparison) = match (country_keys.get(&key), world_keys.get(&key)) {
                (Some(None), _) | (_, Some(None)) => (None, Comparison::Ambiguous),
                (_, Some(Some(rank))) => (Some(*rank), Comparison::Matched),
                _ => (None, Comparison::Unmatched),
            };
            RegionalSong {
                rank: song.rank,
                artist: song.artist.clone(),
                title: song.title.clone(),
                world_rank,
                comparison,
            }
        })
        .collect();
    RegionalSongChart {
        country_code: country_code.into(),
        as_of: country.date,
        window_days: 7,
        country_url: chart_url(slug),
        world_url: chart_url("world"),
        world_available: world.is_some(),
        entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const FIRST: &str = "Friday, 1 January 2027";
    const NEXT: &str = "Saturday, 2 January 2027";

    fn chart_csv(date: &str) -> String {
        let mut fixture = format!("\r\n\"{date}{WINDOW}\"\r\nRank,Artist,Title\r\n");
        for rank in (1..=ROWS).rev() {
            fixture.push_str(&format!("{rank},Fixture Artist,Fixture Song {rank}\r\n"));
        }
        fixture
    }

    #[test]
    fn complete_regional_charts_require_exact_period_date_and_each_distinct_rank() {
        let csv = chart_csv(FIRST);
        let complete = parse_chart(&csv).unwrap();
        let result =
            serde_json::to_value(compare("FI", "finland", &complete, Some(&complete))).unwrap();
        assert_eq!(result["asOf"], "2027-01-01");
        assert_eq!(result["windowDays"], 7);
        assert_eq!(result["worldAvailable"], true);
        assert_eq!(
            result["countryUrl"],
            "https://www.shazam.com/charts/top-200/finland"
        );
        assert_eq!(
            result["worldUrl"],
            "https://www.shazam.com/charts/top-200/world"
        );
        assert_eq!(result["entries"].as_array().unwrap().len(), ROWS);
        for (index, song) in result["entries"].as_array().unwrap().iter().enumerate() {
            assert_eq!(song["rank"], index + 1);
            assert_eq!(song["worldRank"], index + 1);
        }
        let newer = parse_chart(&chart_csv(NEXT)).unwrap();
        // No worldwide chart, or one of another week: the list without worldwide ranks.
        for world in [None, Some(&newer)] {
            let result = serde_json::to_value(compare("FI", "finland", &complete, world)).unwrap();
            let entries = result["entries"].as_array().unwrap();
            assert_eq!(result["worldAvailable"], false);
            assert_eq!(entries.len(), ROWS);
            assert!(entries
                .iter()
                .all(|song| song["comparison"] == "unmatched" && song["worldRank"].is_null()));
        }
        for invalid in [
            csv.replace(WINDOW, " [performance over the past 30 days]"),
            csv.replace(FIRST, "Saturday, 1 January 2027"),
            csv.replace(FIRST, "Friday, 32 January 2027"),
            csv.replace("Rank,Artist,Title", "Rank,Artist,Song"),
            csv.replace("20,Fixture Artist,Fixture Song 20\r\n", ""),
            csv.replace(
                "20,Fixture Artist,Fixture Song 20\r\n",
                "19,Fixture Artist,Fixture Song 20\r\n",
            ),
            csv.replace(
                "20,Fixture Artist,Fixture Song 20\r\n",
                "20,,Fixture Song 20\r\n",
            ),
            csv.replace(
                "20,Fixture Artist,Fixture Song 20\r\n",
                "20,Fixture Artist,\"Fixture Song 20\r\n",
            ),
            csv.replace(
                "20,Fixture Artist,Fixture Song 20\r\n",
                "20,Fixture Artist,\"bad\"tail\r\n",
            ),
            csv.replace(
                "20,Fixture Artist,Fixture Song 20\r\n",
                "20,Fixture Artist,Fixture\"20\r\n",
            ),
        ] {
            assert!(matches!(
                parse_chart(&invalid),
                Err(ChartError::Unavailable)
            ));
        }
    }

    #[test]
    fn comparison_keeps_full_unicode_titles_and_flags_ambiguity_in_either_chart() {
        let country = chart_csv(FIRST)
            .replace(
                "1,Fixture Artist,Fixture Song 1\r\n",
                "1,Élodie,\"Full Title, \"\"Live\"\"\"\r\n",
            )
            .replace(
                "2,Fixture Artist,Fixture Song 2\r\n",
                "2,Élodie,Full Title - alternate\r\n",
            )
            .replace(
                "3,Fixture Artist,Fixture Song 3\r\n",
                "3,Fixture Artist,Fixture Song 4\r\n",
            )
            .replace(
                "6,Fixture Artist,Fixture Song 6\r\n",
                "6,Élodie,No Accent Alias\r\n",
            );
        let world = chart_csv(FIRST)
            .replace(
                "20,Fixture Artist,Fixture Song 20\r\n",
                "20,E\u{301}LODIE,\"Full   Title, \"\"Live\"\"\"\r\n",
            )
            .replace(
                "5,Fixture Artist,Fixture Song 5\r\n",
                "5,Fixture Artist,Fixture Song 7\r\n",
            )
            .replace(
                "6,Fixture Artist,Fixture Song 6\r\n",
                "6,Elodie,No Accent Alias\r\n",
            );
        let country = parse_chart(&country).unwrap();
        let world = parse_chart(&world).unwrap();
        let result = serde_json::to_value(compare("CL", "chile", &country, Some(&world))).unwrap();
        assert_eq!(
            result["entries"][0],
            json!({"artist":"Élodie","title":"Full Title, \"Live\"","rank":1,"worldRank":20,"comparison":"matched"})
        );
        for (index, comparison) in [
            (1, "unmatched"),
            (2, "ambiguous"),
            (3, "ambiguous"),
            (5, "unmatched"),
            (6, "ambiguous"),
        ] {
            assert_eq!(result["entries"][index]["comparison"], comparison);
            assert_eq!(result["entries"][index]["worldRank"], Value::Null);
        }
    }

    #[tokio::test]
    async fn regional_song_chart_rejects_outside_allowlist_without_a_request() {
        assert_eq!(directory().countries.len(), 70);
        assert!(directory().countries.values().all(|slug| safe_slug(slug)));
        let turkey = &directory().countries["TR"];
        assert_eq!(
            Url::parse(&chart_url(turkey)).unwrap().path(),
            "/charts/top-200/t%C3%BCrkiye"
        );
        for selector in [
            "cl",
            " CL",
            "CL/../world",
            "https://www.shazam.com",
            "world",
            "ZZ",
        ] {
            assert!(matches!(
                regional_song_chart(selector, true).await,
                Err(ChartError::UnsupportedCountry)
            ));
        }
    }
}
