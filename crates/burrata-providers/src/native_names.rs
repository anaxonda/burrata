//! The original names of a catalog song that is only known by its Latin ones.
//!
//! Spotify shows a song's original title when its public page is asked in the song's own language
//! ("Let's Walk On" is "그래 걷자" in Korean), Apple does in the store of that country, and
//! MusicBrainz lists artists under their native name with the official Latin spelling ("김창완",
//! "Kim, Chang-Wan"). Deezer has only the Latin names, so its songs are first found at Apple.
//! Nothing is transliterated here. The names find and play an upload of the same length; they never prove a recording, so a
//! match by them is not remembered as verified.
use crate::{
    models::Track,
    search_names::{has_native_script, latin_only},
    Store,
};
use serde_json::{json, Value};
use std::time::Duration;

/// Named after its first user; songs of other catalogs have their provider in the key.
const CACHE: &str = "spotify.native-names.v1";
const LANGUAGES: [&str; 3] = ["ko", "ja", "zh-TW"];
/// The same three languages as Apple's stores: country and language of the answer.
const APPLE_STORES: [(&str, &str); 3] = [("kr", "ko_kr"), ("jp", "ja_jp"), ("tw", "zh_tw")];
const TIME_LIMIT: Duration = Duration::from_secs(8);
/// The most rows Apple gives for one search. It drops a few of a full answer afterwards.
const SEARCH_ROWS: usize = 200;
const CUT_OFF_ROWS: usize = SEARCH_ROWS - SEARCH_ROWS / 20;
/// Of [`TIME_LIMIT`], what finding a Deezer song at Apple may use.
const COUNTERPART_TIME_LIMIT: Duration = Duration::from_secs(4);
const FOUND_TTL: u64 = 30 * 24 * 60 * 60;
const NOTHING_TTL: u64 = 7 * 24 * 60 * 60;
const PARTIAL_TTL: u64 = 5 * 60;
/// MusicBrainz refuses single requests while it is busy; the next one often works.
const ARTIST_TRIES: usize = 3;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct NativeNames {
    pub(crate) titles: Vec<String>,
    pub(crate) artists: Vec<String>,
}

impl NativeNames {
    pub(crate) fn is_empty(&self) -> bool {
        self.titles.is_empty() && self.artists.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Catalog {
    Spotify,
    Apple,
    Deezer,
}

fn catalog(track: &Track) -> Option<Catalog> {
    let numeric = track.provider_id.parse::<u64>().is_ok_and(|id| id > 0);
    match track.provider.as_str() {
        "spotify" => Some(Catalog::Spotify),
        "itunes" if numeric => Some(Catalog::Apple),
        "deezer" if numeric => Some(Catalog::Deezer),
        _ => None,
    }
}

fn cache_id(track: &Track) -> Option<String> {
    Some(match catalog(track)? {
        Catalog::Spotify => track.provider_id.clone(),
        Catalog::Apple | Catalog::Deezer => format!("{}:{}", track.provider, track.provider_id),
    })
}

fn wants_title(track: &Track) -> bool {
    track.provenance["manualFields"]["title"] != true && latin_only(&track.title) == Some(true)
}

fn wants_artist(track: &Track) -> bool {
    let manual = &track.provenance["manualFields"];
    manual["artist"] != true
        && manual["artistCredits"] != true
        && latin_only(&track.artist) == Some(true)
        && track.artist.len() <= 120
        && !track
            .artist
            .contains([',', '&', '/', ';', '+', '(', '[', '"', '\\'])
}

/// Known original names, from the cache only. A name the user corrected is never replaced.
pub(crate) fn cached(store: &Store, track: &Track) -> NativeNames {
    let Some(saved) =
        cache_id(track).and_then(|id| store.get_provider_cache(CACHE, &id).ok().flatten())
    else {
        return NativeNames::default();
    };
    let names = |key: &str| {
        saved[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|name| has_native_script(name))
            .take(5)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    NativeNames {
        titles: if wants_title(track) {
            names("titles")
        } else {
            Vec::new()
        },
        // The artist was looked up by this spelling.
        artists: if wants_artist(track) && saved["artist"].as_str() == Some(track.artist.trim()) {
            names("artists")
        } else {
            Vec::new()
        },
    }
}

/// The original title in one language's description of the track.
fn native_title(track: &Track, entity: &Value) -> Option<String> {
    let title = entity["title"]
        .as_str()
        .or_else(|| entity["name"].as_str())?
        .trim();
    let seconds = entity["duration"].as_f64()? / 1000.0;
    ((seconds - track.duration_seconds?).abs() <= 1.0
        && title.chars().count() <= 200
        && !title.chars().any(char::is_control)
        && has_native_script(title)
        && crate::lyrics_aliases::safe_playback_title(title))
    .then(|| title.to_owned())
}

/// Letters and digits only: romanised names differ in spaces and hyphens ("Chang-Wan").
fn compact(name: &str) -> String {
    burrata_core::recording_identity::search_fold(name)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Lowercase words without accents and punctuation: "A Way" is not "Away".
fn words(name: &str) -> String {
    burrata_core::recording_identity::search_fold(name)
}

/// The one artist of the search result whose official Latin spelling is the requested one and
/// whose own name is in another script. Their other native spellings follow: a Chinese name is
/// written with traditional or simplified characters, depending on the country.
fn native_artist(requested: &str, search: &Value) -> Option<Vec<String>> {
    let hits = search["artists"].as_array()?;
    if search["count"].as_u64()? > hits.len() as u64 {
        return None;
    }
    let requested = compact(requested);
    if requested.chars().count() < 5 {
        return None;
    }
    let mut owners = hits.iter().filter(|hit| {
        let sort_name = hit["sort-name"].as_str().unwrap_or_default();
        let swapped = sort_name
            .split_once(',')
            .map(|(family, given)| format!("{given} {family}"));
        let owns = hit["name"]
            .as_str()
            .into_iter()
            .chain([sort_name])
            .chain(swapped.as_deref())
            .chain(
                hit["aliases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|alias| alias["type"].as_str() != Some("Search hint"))
                    .filter_map(|alias| alias["name"].as_str()),
            )
            .any(|name| compact(name) == requested);
        owns
    });
    let owner = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    let name = owner["name"].as_str()?.trim();
    if latin_only(name) != Some(false) {
        return None;
    }
    let mut names = vec![name.to_owned()];
    let aliases = owner["aliases"].as_array().into_iter().flatten();
    for alias in aliases.filter(|alias| {
        alias["type"].as_str() == Some("Artist name") && alias["locale"].as_str().is_some()
    }) {
        let alias = alias["name"].as_str().unwrap_or_default().trim();
        if names.len() < 3
            && latin_only(alias) == Some(false)
            && alias.chars().count() <= 120
            && !names.iter().any(|known| known == alias)
        {
            names.push(alias.to_owned());
        }
    }
    Some(names)
}

/// The song's only performer as its own page writes them.
fn page_artist(track: &Track, entity: &Value) -> Option<String> {
    let [artist] = entity["artists"].as_array()?.as_slice() else {
        return None;
    };
    let seconds = entity["duration"].as_f64()? / 1000.0;
    let name = artist["name"].as_str()?.trim();
    ((seconds - track.duration_seconds?).abs() <= 1.0
        && name.chars().count() <= 120
        && !name.chars().any(char::is_control)
        && latin_only(name) == Some(false))
    .then(|| name.to_owned())
}

/// One store's row of the Apple song `id`, in the form of a Spotify page. A store that does not
/// sell the song has answered, with nothing.
fn apple_page(id: u64, answer: &Value) -> Result<Value, String> {
    let rows = answer["results"]
        .as_array()
        .ok_or("Apple returned an invalid song")?;
    let Some(row) = rows
        .iter()
        .find(|row| row["kind"] == "song" && row["trackId"].as_u64() == Some(id))
    else {
        return Ok(Value::Null);
    };
    // Apple joins several performers in one text.
    let artists = row["artistName"]
        .as_str()
        .filter(|name| !name.contains([',', '&', '/', ';', '+', '、', '，', '＆', '×']))
        .map(|name| json!({"name":name}));
    Ok(json!({
        "title":row["trackName"],
        "duration":row["trackTimeMillis"],
        "artists":artists.into_iter().collect::<Vec<_>>(),
    }))
}

/// Whether a Deezer song says enough to be found at Apple. Deezer repeats a version in the title;
/// one that is missing there cannot be compared.
fn comparable(track: &Track) -> bool {
    let title = words(&track.title);
    let version = words(track.version.as_deref().unwrap_or_default());
    !title.is_empty()
        && !compact(&track.artist).is_empty()
        && !words(track.album.as_deref().unwrap_or_default()).is_empty()
        && (version.is_empty() || format!(" {title} ").contains(&format!(" {version} ")))
}

/// The one Apple song with the title, artist, album and length of a Deezer song.
fn apple_counterpart(track: &Track, search: &Value) -> Result<Option<u64>, String> {
    let rows = search["results"]
        .as_array()
        .ok_or("Apple returned an invalid search result")?;
    let title = words(&track.title);
    let artist = compact(&track.artist);
    let album = words(track.album.as_deref().unwrap_or_default());
    if !comparable(track) {
        return Ok(None);
    }
    let is = |value: &Value, wanted: &str| value.as_str().is_some_and(|v| words(v) == wanted);
    let same_album = |value: &Value| {
        // Apple's own label for a short release, which no other catalog writes.
        let bare = value
            .as_str()
            .and_then(|v| v.strip_suffix(" - Single").or(v.strip_suffix(" - EP")));
        is(value, &album) || bare.is_some_and(|bare| words(bare) == album)
    };
    let found = rows
        .iter()
        .filter(|row| {
            row["kind"] == "song"
                && is(&row["trackName"], &title)
                && row["artistName"]
                    .as_str()
                    .is_some_and(|name| compact(name) == artist)
                && same_album(&row["collectionName"])
                && row["trackTimeMillis"]
                    .as_f64()
                    .zip(track.duration_seconds)
                    .is_some_and(|(ms, wanted)| (ms / 1000.0 - wanted).abs() <= 1.0)
        })
        .filter_map(|row| row["trackId"].as_u64().filter(|id| *id > 0))
        .collect::<std::collections::BTreeSet<_>>();
    Ok(match found.len() {
        1 => found.first().copied(),
        _ => None,
    })
}

async fn apple(path: &str, params: &[(&str, String)]) -> Result<Value, String> {
    // Dropping the lookup cancels the request.
    let (_running, cancel) = tokio::sync::watch::channel(false);
    let url = crate::playback_util::apple_endpoint(path, params)?;
    crate::diagnostic_metrics::record_http_send_attempt();
    crate::playback_util::apple_json(url, cancel).await
}

/// [`page_names`] of the Apple song `id` in the stores that name songs in their own script.
async fn apple_names<F, Fut>(
    track: &Track,
    id: u64,
    until: tokio::time::Instant,
    fetch: F,
) -> Result<(NativeNames, bool), String>
where
    F: Fn(&'static str, Vec<(&'static str, String)>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    page_names(track, APPLE_STORES, until, |(country, language)| {
        let answer = fetch(
            "lookup",
            vec![
                ("id", id.to_string()),
                ("country", country.into()),
                ("lang", language.into()),
            ],
        );
        async move { apple_page(id, &answer.await?) }
    })
    .await
}

/// [`apple_names`] of a Deezer song, once Apple is known to have the same one. No such song, or
/// more than one, is an answer too; a song that cannot be compared, or a search that was cut off,
/// is not.
async fn deezer_names<F, Fut>(
    track: &Track,
    until: tokio::time::Instant,
    fetch: F,
) -> Result<(NativeNames, bool), String>
where
    F: Fn(&'static str, Vec<(&'static str, String)>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let unknown_yet = || Ok((NativeNames::default(), false));
    // What the user wrote does not describe Deezer's song, and it is not sent anywhere.
    let manual = &track.provenance["manualFields"];
    let edited = [
        "title",
        "artist",
        "artistCredits",
        "album",
        "version",
        "durationSeconds",
    ]
    .iter()
    .any(|field| manual[*field] == true);
    if edited || !comparable(track) {
        return unknown_yet();
    }
    let term = format!("{} {}", track.title.trim(), track.artist.trim());
    if term.len() > 400 || term.chars().any(char::is_control) {
        return unknown_yet();
    }
    crate::artist_alias_discovery::charge_request_budget()?;
    let search = fetch(
        "search",
        vec![
            ("term", term),
            ("media", "music".into()),
            ("entity", "song".into()),
            ("country", "us".into()),
            ("limit", SEARCH_ROWS.to_string()),
        ],
    );
    let search_until = until.min(tokio::time::Instant::now() + COUNTERPART_TIME_LIMIT);
    let found = tokio::time::timeout_at(search_until, search)
        .await
        .unwrap_or_else(|_| Err("Finding the song at Apple took too long".into()))?;
    let counterpart = apple_counterpart(track, &found)?;
    let rows = found["results"].as_array().map_or(0, Vec::len);
    if rows >= CUT_OFF_ROWS {
        return unknown_yet();
    }
    match counterpart {
        Some(id) => apple_names(track, id, until, fetch).await,
        None => Ok((NativeNames::default(), true)),
    }
}

/// The original title and performer of `track` on its own pages. Each page counts towards the
/// shared request budget. The flag tells whether every page answered.
async fn page_names<P, F, Fut>(
    track: &Track,
    pages: [P; 3],
    until: tokio::time::Instant,
    fetch: F,
) -> Result<(NativeNames, bool), String>
where
    F: Fn(P) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let pages = futures_util::future::join_all(pages.map(|page| {
        let page = crate::artist_alias_discovery::charge_request_budget().map(|()| fetch(page));
        async move {
            // One page that hangs must not cost the answers of the others.
            tokio::time::timeout_at(until, page?)
                .await
                .unwrap_or_else(|_| Err("Original titles took too long".into()))
        }
    }))
    .await;
    let mut names = NativeNames::default();
    let answered = pages.iter().filter(|page| page.is_ok()).count();
    if let (0, Some(Err(error))) = (answered, pages.first()) {
        return Err(error.clone());
    }
    let complete = answered == pages.len();
    for page in pages.into_iter().flatten() {
        let title = wants_title(track).then(|| native_title(track, &page));
        let artist = wants_artist(track).then(|| page_artist(track, &page));
        for (list, name) in [(&mut names.titles, title), (&mut names.artists, artist)] {
            if let Some(name) = name.flatten().filter(|name| !list.contains(name)) {
                list.push(name);
            }
        }
    }
    Ok((names, complete))
}

/// Only a busy server or a broken connection; not a refusal or a spent request budget.
fn may_work_again(error: &str) -> bool {
    error.starts_with("Artist discovery HTTP 5") || error == "Artist discovery transport failed"
}

/// Whether the original names of this song could help and were not looked up yet.
pub(crate) fn unknown(store: &Store, track: &Track) -> bool {
    cache_id(track).is_some_and(|id| {
        track.duration_seconds.is_some()
            && (wants_title(track) || wants_artist(track))
            && matches!(store.get_provider_cache(CACHE, &id), Ok(None))
    })
}

/// Whether the original title could help and was not looked up yet, whatever is known of the artist.
pub(crate) fn title_unknown(store: &Store, track: &Track) -> bool {
    wants_title(track)
        && unknown(store, track)
        && !crate::lyrics_aliases::cached_playback_titles(store, track)
            .titles()
            .iter()
            .any(|title| has_native_script(title))
}

/// What one source did not answer must not lose what the other one did; it is asked again soon.
fn combine(
    pages: Result<(NativeNames, bool), String>,
    artists: Result<Vec<String>, String>,
) -> Result<(NativeNames, u64), String> {
    let complete = pages
        .as_ref()
        .is_ok_and(|(names, complete)| *complete && (artists.is_ok() || !names.artists.is_empty()));
    let mut names = match (pages, &artists) {
        (Err(error), Err(_)) => return Err(error),
        (pages, _) => pages.unwrap_or_default().0,
    };
    for artist in artists.unwrap_or_default() {
        if !names.artists.contains(&artist) {
            names.artists.push(artist);
        }
    }
    if !complete && names.is_empty() {
        return Err("Original names are not available right now".into());
    }
    let ttl = match (complete, names.is_empty()) {
        (false, _) => PARTIAL_TTL,
        (true, true) => NOTHING_TTL,
        (true, false) => FOUND_TTL,
    };
    Ok((names, ttl))
}

pub(crate) async fn discover(store: &Store, track: &Track) -> Result<(), String> {
    let (Some(catalog), Some(id)) = (catalog(track), cache_id(track)) else {
        return Ok(());
    };
    if !unknown(store, track) {
        return Ok(());
    }
    let until = tokio::time::Instant::now() + TIME_LIMIT;
    let ask_apple = |path, params: Vec<_>| async move { apple(path, &params).await };
    let pages = async {
        match catalog {
            Catalog::Spotify => {
                page_names(track, LANGUAGES, until, |language| {
                    crate::remote_playlists::anonymous_spotify_embed_track(
                        &track.provider_id,
                        language,
                    )
                })
                .await
            }
            Catalog::Apple => {
                let id = track
                    .provider_id
                    .parse()
                    .map_err(|_| "Invalid Apple song")?;
                apple_names(track, id, until, ask_apple).await
            }
            Catalog::Deezer => deezer_names(track, until, ask_apple).await,
        }
    };
    let artists = async {
        if !wants_artist(track) {
            return Ok(Vec::new());
        }
        let name = track.artist.trim();
        let mut tries = 1;
        let search = loop {
            let answer = crate::artist_alias_discovery::fetch(
                "https://musicbrainz.org/ws/2/artist/",
                &[
                    (
                        "query",
                        format!("artist:\"{name}\" OR alias:\"{name}\" OR sortname:\"{name}\""),
                    ),
                    ("fmt", "json".into()),
                    ("limit", "10".into()),
                ],
            )
            .await;
            match answer {
                Ok(found) => break found,
                Err(error) if tries == ARTIST_TRIES || !may_work_again(&error) => {
                    return Err(error)
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(1200)).await,
            }
            tries += 1;
        };
        Ok(native_artist(name, &search).unwrap_or_default())
    };
    let (pages, artists) = tokio::join!(pages, async {
        tokio::time::timeout_at(until, artists)
            .await
            .unwrap_or_else(|_| Err("Original artist names took too long".into()))
    },);
    let (names, ttl) = combine(pages, artists)?;
    store.set_provider_cache(
        CACHE,
        &id,
        &json!({"titles":names.titles,"artists":names.artists,"artist":track.artist.trim()}),
        ttl as _,
    )?;
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn remember_for_test(store: &Store, track: &Track, titles: &[&str], artists: &[&str]) {
    store
        .set_provider_cache(
            CACHE,
            &cache_id(track).unwrap(),
            &json!({"titles":titles,"artists":artists,"artist":track.artist}),
            60,
        )
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> Track {
        Track {
            id: "spotify:2U1Eu386dNyt83f3kXTWMu".into(),
            provider: "spotify".into(),
            provider_id: "2U1Eu386dNyt83f3kXTWMu".into(),
            title: "Let's Walk On".into(),
            artist: "Kim Chang-Wan".into(),
            duration_seconds: Some(228.893),
            ..Track::default()
        }
    }

    fn soon() -> tokio::time::Instant {
        tokio::time::Instant::now() + TIME_LIMIT
    }

    #[test]
    fn a_refused_song_asks_for_its_original_names_once() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("n.sqlite")).unwrap();
        let latin = song();
        assert!(unknown(&store, &latin));
        for provider in ["deezer", "itunes"] {
            // The page of another catalog has another id; only a real one is asked for.
            let mut other = latin.clone();
            other.provider = provider.into();
            assert!(!unknown(&store, &other));
            other.provider_id = "2956451511".into();
            assert!(unknown(&store, &other));
        }
        for provider in ["youtube", "catalog", "local"] {
            let mut other = latin.clone();
            (other.provider, other.provider_id) = (provider.into(), "2956451511".into());
            assert!(!unknown(&store, &other), "{provider}");
        }
        let mut no_length = latin.clone();
        no_length.duration_seconds = None;
        assert!(!unknown(&store, &no_length));
        remember_for_test(&store, &latin, &[], &[]);
        assert!(!unknown(&store, &latin));
    }

    #[test]
    fn one_silent_source_keeps_the_other_ones_names() {
        let names = |titles: &[&str], artists: &[&str]| NativeNames {
            titles: titles.iter().map(|name| (*name).to_owned()).collect(),
            artists: artists.iter().map(|name| (*name).to_owned()).collect(),
        };
        let busy = || Err("busy".to_owned());
        let title = || names(&["그래 걷자"], &[]);
        assert_eq!(
            combine(Ok((title(), true)), busy()),
            Ok((title(), PARTIAL_TTL))
        );
        assert_eq!(
            combine(Ok((title(), true)), Ok(vec![])),
            Ok((title(), FOUND_TTL))
        );
        let both = || names(&["고추잠자리"], &["조용필"]);
        assert_eq!(combine(Ok((both(), true)), busy()), Ok((both(), FOUND_TTL)));
        assert_eq!(
            combine(Ok((both(), true)), Ok(vec!["조용필".into()])),
            Ok((both(), FOUND_TTL))
        );
        assert_eq!(
            combine(Ok((names(&[], &[]), true)), Ok(vec![])),
            Ok((names(&[], &[]), NOTHING_TTL))
        );
        // One of the pages was silent: what the others said counts, for a short time.
        assert_eq!(
            combine(Ok((both(), false)), Ok(vec![])),
            Ok((both(), PARTIAL_TTL))
        );
        assert!(combine(Ok((names(&[], &[]), false)), Ok(vec![])).is_err());
        // Nothing is remembered while a source that may know the names is silent.
        assert!(combine(Ok((names(&[], &[]), true)), busy()).is_err());
        assert!(combine(Err("busy".into()), busy()).is_err());
    }

    #[tokio::test]
    async fn a_silent_page_does_not_lose_the_other_pages() {
        let song = song();
        let pages = |silent: usize| {
            let asked = std::cell::Cell::new(0);
            let song = &song;
            async move {
                page_names(song, LANGUAGES, soon(), |_| {
                    asked.set(asked.get() + 1);
                    let silent = asked.get() <= silent;
                    async move {
                        if silent {
                            return Err("HTTP 503".to_owned());
                        }
                        Ok(json!({"title":"그래 걷자","duration":228893,
                            "artists":[{"name":"김창완"}]}))
                    }
                })
                .await
            }
        };
        let run = |silent| crate::artist_alias_discovery::with_discovery_budget(pages(silent));
        for (silent, complete) in [(0, true), (1, false), (2, false)] {
            let (names, all) = run(silent).await.0.unwrap();
            assert_eq!((names.titles.len(), names.artists.len()), (1, 1));
            assert_eq!(all, complete);
        }
        assert!(run(3).await.0.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_page_does_not_lose_the_other_pages() {
        let song = song();
        let asked = std::cell::Cell::new(0);
        let pages = page_names(&song, LANGUAGES, soon(), |_| {
            asked.set(asked.get() + 1);
            let hangs = asked.get() == 2;
            async move {
                if hangs {
                    std::future::pending::<()>().await;
                }
                Ok(json!({"title":"그래 걷자","duration":228893}))
            }
        });
        let (found, _) = crate::artist_alias_discovery::with_discovery_budget(pages).await;
        let (names, complete) = found.unwrap();
        assert_eq!(names.titles, ["그래 걷자"]);
        assert!(!complete);
    }

    #[test]
    fn only_a_busy_server_is_asked_again() {
        assert!(may_work_again("Artist discovery HTTP 503"));
        assert!(may_work_again("Artist discovery transport failed"));
        for error in [
            "Artist discovery rate limited",
            "Artist discovery HTTP 404",
            "Artist discovery request budget exhausted",
        ] {
            assert!(!may_work_again(error));
        }
    }

    #[test]
    fn a_page_names_the_only_performer_of_the_same_recording() {
        let page = |artists: Value, duration: u64| json!({"artists":artists,"duration":duration});
        let one = json!([{"name":"김창완"}]);
        assert_eq!(
            page_artist(&song(), &page(one.clone(), 228893)).as_deref(),
            Some("김창완")
        );
        assert_eq!(page_artist(&song(), &page(one, 260000)), None);
        for artists in [
            json!([{"name":"Kim Chang-Wan"}]),
            json!([{"name":"김창완"},{"name":"아이유"}]),
            json!([]),
            Value::Null,
        ] {
            assert_eq!(page_artist(&song(), &page(artists, 228893)), None);
        }
    }

    #[test]
    fn only_the_same_songs_title_in_its_own_script_counts() {
        let title = |title: &str, duration: u64| {
            native_title(&song(), &json!({"title":title,"duration":duration}))
        };
        assert_eq!(title("그래 걷자", 228893).as_deref(), Some("그래 걷자"));
        assert_eq!(title("Let's Walk On", 228893), None);
        assert_eq!(title("그래 걷자", 260000), None);
        assert_eq!(native_title(&song(), &json!({"title":"그래 걷자"})), None);
    }

    #[test]
    fn the_native_artist_must_be_the_only_owner_of_the_latin_spelling() {
        let kim = json!({"name":"김창완","sort-name":"Kim, Chang-Wan",
            "aliases":[{"name":"Kim Changwan"}]});
        let found = |rows: Vec<Value>, count: usize| {
            native_artist("Kim Chang-Wan", &json!({"count":count,"artists":rows}))
                .map(|names| names.join("|"))
        };
        assert_eq!(found(vec![kim.clone()], 1).as_deref(), Some("김창완"));
        // Two people romanised alike, an incomplete list, another name, or a Latin main name.
        let other = json!({"name":"김창환","sort-name":"Kim, Chang-wan"});
        assert_eq!(found(vec![kim.clone(), other], 2), None);
        assert_eq!(found(vec![kim], 11), None);
        assert_eq!(
            found(vec![json!({"name":"김창","sort-name":"Kim, Chang"})], 1),
            None
        );
        assert_eq!(
            found(
                vec![json!({"name":"Kim Chang-Wan","sort-name":"Kim, Chang-Wan"})],
                1
            ),
            None
        );
    }

    #[test]
    fn an_artist_brings_the_spellings_of_other_countries() {
        let alias = |name: &str, kind: &str, locale: Option<&str>| json!({"name":name,"type":kind,"locale":locale});
        let jay = json!({"count":1,"artists":[{"name":"周杰倫","sort-name":"Chou, Jay","aliases":[
            alias("Jay Chou", "Artist name", Some("en")),
            alias("周杰伦", "Artist name", Some("zh_Hans")),
            alias("周董", "Search hint", Some("zh")),
            alias("周杰侖", "Legal name", Some("zh")),
        ]}]});
        let names = native_artist("Jay Chou", &jay).unwrap();
        assert_eq!(names, ["周杰倫", "周杰伦"]);
        assert_eq!(native_artist("Jay Chung", &jay), None);
    }

    #[tokio::test]
    async fn every_page_counts_towards_the_shared_request_budget() {
        use crate::artist_alias_discovery::{charge_request_budget, with_discovery_budget};
        let fetched = std::cell::Cell::new(0);
        let song = song();
        let titles = || {
            page_names(&song, LANGUAGES, soon(), |_| {
                fetched.set(fetched.get() + 1);
                async { Ok(json!({"title":"그래 걷자","duration":228893})) }
            })
        };
        let (found, stats) = with_discovery_budget(titles()).await;
        assert_eq!(found.unwrap().0.titles, ["그래 걷자"]);
        assert_eq!((stats.requests, fetched.get()), (3, 3));
        fetched.set(0);
        let (found, stats) = with_discovery_budget(async {
            for _ in 0..23 {
                charge_request_budget().unwrap();
            }
            titles().await
        })
        .await;
        // The one page the budget still allowed counts, but not as a complete answer.
        assert!(!found.unwrap().1);
        assert_eq!((stats.requests, fetched.get()), (24, 1));
    }

    #[test]
    fn corrected_names_are_left_alone() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("n.sqlite")).unwrap();
        remember_for_test(&store, &song(), &["그래 걷자"], &["김창완"]);
        assert_eq!(
            cached(&store, &song()),
            NativeNames {
                titles: vec!["그래 걷자".into()],
                artists: vec!["김창완".into()]
            }
        );
        let mut corrected = song();
        corrected.provenance = json!({"manualFields":{"title":true,"artist":true}});
        assert!(cached(&store, &corrected).is_empty());
        let mut renamed = song();
        renamed.artist = "Someone Else".into();
        assert!(cached(&store, &renamed).artists.is_empty());
    }

    fn dragonfly(provider: &str, id: &str, artist: &str, seconds: f64) -> Track {
        Track {
            id: format!("{provider}:{id}"),
            provider: provider.into(),
            provider_id: id.into(),
            title: "Red Dragonfly".into(),
            artist: artist.into(),
            album: Some("30th Anniversary Greatest Hits, Pt. 2".into()),
            duration_seconds: Some(seconds),
            ..Track::default()
        }
    }

    fn apple_row(id: u64, title: &str, artist: &str, album: &str, ms: u64) -> Value {
        json!({"kind":"song","trackId":id,"trackName":title,"artistName":artist,
            "collectionName":album,"trackTimeMillis":ms})
    }

    const ALBUM: &str = "30th Anniversary Greatest Hits, Pt. 2";

    /// What Apple's search answers for "Red Dragonfly Cho Yong Pil".
    fn apple_search() -> Vec<Value> {
        let singer = "Cho Yong-pil";
        vec![
            apple_row(1763978494, "Red Dragonfly", singer, ALBUM, 327027),
            apple_row(1764059254, "Red Dragonfly", singer, "Best 2", 330400),
            apple_row(
                1764204242,
                "Red Dragonfly (Live)",
                singer,
                "The History / The 40th Anniversary Live Concert (Live)",
                247067,
            ),
        ]
    }

    fn apple_store(country: &str) -> Value {
        let (title, artist) = match country {
            "kr" => ("고추잠자리", "조용필"),
            "jp" => ("Red Dragonfly", "チョー・ヨンピル"),
            _ => ("Red Dragonfly", "Yong Pil Cho"),
        };
        json!({"results":[apple_row(1763978494, title, artist, ALBUM, 327027)]})
    }

    type Params = Vec<(&'static str, String)>;

    fn param(params: &Params, key: &str) -> String {
        let found = params.iter().find(|(name, _)| *name == key);
        found.map(|(_, value)| value.clone()).unwrap_or_default()
    }

    #[tokio::test]
    async fn apple_and_deezer_songs_get_their_original_names_from_apples_stores() {
        let asked = std::cell::RefCell::new(Vec::new());
        let fetch = |path: &'static str, params: Params| {
            asked
                .borrow_mut()
                .push((path, param(&params, "id"), param(&params, "country")));
            let answer = match path {
                "search" => json!({"results":apple_search()}),
                _ => apple_store(&param(&params, "country")),
            };
            async move { Ok(answer) }
        };
        let apple = dragonfly("itunes", "1763978494", "Cho Yong-pil", 327.027);
        let (names, complete) = apple_names(&apple, 1763978494, soon(), fetch)
            .await
            .unwrap();
        assert!(complete);
        assert_eq!(names.titles, ["고추잠자리"]);
        assert_eq!(names.artists, ["조용필", "チョー・ヨンピル"]);
        assert_eq!(asked.borrow().len(), 3);
        asked.borrow_mut().clear();
        let deezer = dragonfly("deezer", "2956451511", "CHO YONG PIL", 327.0);
        let (found, stats) = crate::artist_alias_discovery::with_discovery_budget(deezer_names(
            &deezer,
            soon(),
            fetch,
        ))
        .await;
        assert_eq!(found.unwrap(), (names, true));
        assert_eq!(stats.requests, 4);
        let lookup = |country: &str| ("lookup", "1763978494".to_owned(), country.to_owned());
        assert_eq!(
            *asked.borrow(),
            [
                ("search", String::new(), "us".into()),
                lookup("kr"),
                lookup("jp"),
                lookup("tw")
            ]
        );
    }

    #[test]
    fn a_deezer_song_is_the_only_apple_song_that_agrees_in_everything() {
        let deezer = dragonfly("deezer", "2956451511", "CHO YONG PIL", 327.0);
        let found = |track: &Track, rows: Vec<Value>| {
            apple_counterpart(track, &json!({"results":rows})).unwrap()
        };
        assert_eq!(found(&deezer, apple_search()), Some(1763978494));
        let single = |album: &str| {
            let rows = vec![apple_row(7, "Red Dragonfly", "Cho Yong-pil", album, 327000)];
            let mut track = deezer.clone();
            track.album = Some("Red Dragonfly".into());
            found(&track, rows)
        };
        assert_eq!(single("Red Dragonfly - Single"), Some(7));
        assert_eq!(single("Red Dragonfly (Live)"), None);
        // One thing differs: the version, performer, album or length.
        for (title, artist, album, ms) in [
            ("Red Dragonfly (Live)", "Cho Yong-pil", ALBUM, 327027),
            ("Red Dragonfly (Remix)", "Cho Yong-pil", ALBUM, 327027),
            ("Red Dragonfly", "Seodo", ALBUM, 327027),
            ("Red Dragonfly", "Cho Yong-pil & IU", ALBUM, 327027),
            ("Red Dragonfly", "Cho Yong-pil", "Best 2", 327027),
            ("Red Dragonfly", "Cho Yong-pil", ALBUM, 330400),
        ] {
            let rows = vec![apple_row(7, title, artist, album, ms)];
            assert_eq!(found(&deezer, rows), None, "{title} {artist} {album} {ms}");
        }
        // Words count in a title and an album; a performer's name may be joined differently.
        let mut away = deezer.clone();
        away.title = "A Way".into();
        for (title, wanted) in [("Away", None), ("A-Way", Some(7)), ("A Way", Some(7))] {
            let rows = vec![apple_row(7, title, "Cho Yongpil", ALBUM, 327000)];
            assert_eq!(found(&away, rows), wanted, "{title}");
        }
        // Two songs that both agree are ambiguous; the same row twice is not.
        let row = |id| apple_row(id, "Red Dragonfly", "Cho Yong-pil", ALBUM, 327027);
        assert_eq!(found(&deezer, vec![row(7), row(8)]), None);
        assert_eq!(found(&deezer, vec![row(7), row(7)]), Some(7));
        let changed = |change: fn(&mut Track)| {
            let mut track = deezer.clone();
            change(&mut track);
            found(&track, apple_search())
        };
        assert_eq!(changed(|track| track.album = None), None);
        assert_eq!(changed(|track| track.duration_seconds = None), None);
        assert_eq!(changed(|track| track.version = Some("Live".into())), None);
        assert_eq!(
            changed(|track| track.title = "Red Dragonfly (Live)".into()),
            None
        );
        assert!(apple_counterpart(&deezer, &json!({"errorMessage":"busy"})).is_err());
    }

    #[tokio::test]
    async fn what_apple_could_not_tell_is_not_remembered_as_nothing() {
        let deezer = dragonfly("deezer", "2956451511", "CHO YONG PIL", 327.0);
        let asked = std::cell::Cell::new(0);
        let run = |track: Track, rows: Vec<Value>| {
            let asked = &asked;
            async move {
                asked.set(0);
                let answer = deezer_names(&track, soon(), |path, params: Params| {
                    asked.set(asked.get() + 1);
                    let answer = match path {
                        "search" => json!({"results":rows}),
                        _ => apple_store(&param(&params, "country")),
                    };
                    async move { Ok(answer) }
                })
                .await
                .unwrap();
                (answer, asked.get())
            }
        };
        let nothing = |complete| (NativeNames::default(), complete);
        // Apple does not have it: that is an answer.
        assert_eq!(run(deezer.clone(), vec![]).await, (nothing(true), 1));
        // Cut off: neither "no such song" nor "only one" is certain.
        let other = || apple_row(9, "Another Song", "Someone", "Else", 1000);
        let mut full = apple_search();
        full.resize_with(198, other);
        assert_eq!(run(deezer.clone(), full).await, (nothing(false), 1));
        // Without an album there is nothing to compare yet. Text the user wrote is never sent.
        let mut no_album = deezer.clone();
        no_album.album = None;
        let run_offline = |track| run(track, apple_search());
        assert_eq!(run_offline(no_album).await, (nothing(false), 0));
        // Nor with a version the title does not have, or without a usable title. Nothing is
        // remembered then, so the corrected song is looked up at once.
        let mut version = deezer.clone();
        version.version = Some("Live".into());
        assert_eq!(run_offline(version.clone()).await, (nothing(false), 0));
        let mut title = deezer.clone();
        title.title = "?".into();
        assert_eq!(run_offline(title).await, (nothing(false), 0));
        let mut long = deezer.clone();
        long.title = "Red ".repeat(120);
        assert_eq!(run_offline(long).await, (nothing(false), 0));
        version.version = None;
        let ((names, complete), requests) = run_offline(version).await;
        assert_eq!((names.titles.len(), complete, requests), (1, true, 4));
        for field in ["title", "artist", "artistCredits", "album"] {
            let mut edited = deezer.clone();
            edited.provenance = json!({"manualFields":{field:true}});
            assert_eq!(run_offline(edited).await, (nothing(false), 0), "{field}");
        }
        // The artist MusicBrainz knows still counts, for a short time.
        let artist = || Ok(vec!["조용필".to_owned()]);
        let (names, ttl) = combine(Ok(nothing(false)), artist()).unwrap();
        assert_eq!((names.artists, ttl), (vec!["조용필".into()], PARTIAL_TTL));
        assert!(combine(Ok(nothing(false)), Ok(vec![])).is_err());
    }

    #[test]
    fn a_store_answers_only_for_the_song_that_was_asked_for() {
        let song = dragonfly("itunes", "1763978494", "Cho Yong-pil", 327.027);
        let page = |row: Value| apple_page(1763978494, &json!({"results":[row]})).unwrap();
        let row = |title: &str, artist: &str, ms| apple_row(1763978494, title, artist, ALBUM, ms);
        let names = |page: &Value| (native_title(&song, page), page_artist(&song, page));
        assert_eq!(
            names(&page(row("고추잠자리", "조용필", 327027))),
            (Some("고추잠자리".into()), Some("조용필".into()))
        );
        for (title, artist, ms) in [
            ("고추잠자리", "조용필", 330400),
            ("고추잠자리 (Live)", "조용필 & 아이유", 327027),
            ("고추잠자리 (Remix)", "조용필, 아이유", 327027),
            ("Red Dragonfly", "Cho Yong-pil", 327027),
        ] {
            let page = page(row(title, artist, ms));
            assert_eq!(names(&page), (None, None), "{title} {artist} {ms}");
        }
        // Not sold there, or a row of another song.
        let none = apple_page(1763978494, &json!({"results":[]})).unwrap();
        let other = page(apple_row(1764059254, "고추잠자리", "조용필", ALBUM, 327027));
        assert_eq!((none, other), (Value::Null, Value::Null));
        assert!(apple_page(1763978494, &json!({})).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_deezer_song_costs_no_more_time_than_the_others() {
        let deezer = dragonfly("deezer", "2956451511", "CHO YONG PIL", 327.0);
        let run = |search_seconds: u64, hanging: &'static str| {
            let deezer = &deezer;
            async move {
                let started = tokio::time::Instant::now();
                let found = deezer_names(deezer, soon(), |path, params: Params| async move {
                    let country = param(&params, "country");
                    if path == "search" {
                        tokio::time::sleep(Duration::from_secs(search_seconds)).await;
                        return Ok(json!({"results":apple_search()}));
                    }
                    if country == hanging {
                        std::future::pending::<()>().await;
                    }
                    Ok(apple_store(&country))
                })
                .await;
                assert!(started.elapsed() <= TIME_LIMIT + Duration::from_millis(5));
                found
            }
        };
        let (names, complete) = run(3, "tw").await.unwrap();
        assert_eq!((names.titles.len(), complete), (1, false));
        // Without an answer to the search nothing is known, and nothing is remembered.
        assert!(run(5, "").await.is_err());
    }

    #[test]
    fn every_catalog_keeps_its_own_names() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("n.sqlite")).unwrap();
        // An entry written before other catalogs were asked.
        let entry = json!({"titles":["그래 걷자"],"artists":["김창완"],"artist":"Kim Chang-Wan"});
        store
            .set_provider_cache(CACHE, "2U1Eu386dNyt83f3kXTWMu", &entry, 60)
            .unwrap();
        assert_eq!(cached(&store, &song()).titles, ["그래 걷자"]);
        let deezer = dragonfly("deezer", "2956451511", "CHO YONG PIL", 327.0);
        let apple = dragonfly("itunes", "2956451511", "CHO YONG PIL", 327.0);
        remember_for_test(&store, &deezer, &["고추잠자리"], &["조용필"]);
        assert_eq!(cached(&store, &deezer).artists, ["조용필"]);
        assert!(!unknown(&store, &deezer));
        assert!(cached(&store, &apple).is_empty());
        assert!(unknown(&store, &apple));
        let mut corrected = deezer.clone();
        corrected.provenance = json!({"manualFields":{"title":true,"artist":true}});
        assert!(cached(&store, &corrected).is_empty());
    }
}
