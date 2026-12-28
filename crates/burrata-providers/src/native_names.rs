//! The original names of a Spotify song that is only known by its Latin ones.
//!
//! Spotify shows a song's original title when its public page is asked in the song's own language
//! ("Let's Walk On" is "그래 걷자" in Korean), and MusicBrainz lists artists under their native
//! name with the official Latin spelling ("김창완", "Kim, Chang-Wan"). Nothing is transliterated
//! here. The names find and play an upload of the same length; they never prove a recording, so a
//! match by them is not remembered as verified.
use crate::{
    models::Track,
    search_names::{has_native_script, latin_only},
    Store,
};
use serde_json::{json, Value};
use std::time::Duration;

const CACHE: &str = "spotify.native-names.v1";
const LANGUAGES: [&str; 3] = ["ko", "ja", "zh-TW"];
const TIME_LIMIT: Duration = Duration::from_secs(8);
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
    if track.provider != "spotify" {
        return NativeNames::default();
    }
    let Some(saved) = store
        .get_provider_cache(CACHE, &track.provider_id)
        .ok()
        .flatten()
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
            .take(3)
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

/// The one artist of the search result whose official Latin spelling is the requested one and
/// whose own name is in another script.
fn native_artist(requested: &str, search: &Value) -> Option<String> {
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
    (latin_only(name) == Some(false)).then(|| name.to_owned())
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

/// The original title and performer of `track` on its own pages. Each page counts towards the
/// shared request budget. The flag tells whether every page answered.
async fn page_names<F, Fut>(track: &Track, fetch: F) -> Result<(NativeNames, bool), String>
where
    F: Fn(&'static str) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let pages = futures_util::future::join_all(LANGUAGES.map(|language| {
        let page = crate::artist_alias_discovery::charge_request_budget().map(|()| fetch(language));
        async move {
            // One page that hangs must not cost the answers of the others.
            tokio::time::timeout(TIME_LIMIT, page?)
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
    track.provider == "spotify"
        && track.duration_seconds.is_some()
        && (wants_title(track) || wants_artist(track))
        && matches!(
            store.get_provider_cache(CACHE, &track.provider_id),
            Ok(None)
        )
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
    if !unknown(store, track) {
        return Ok(());
    }
    let pages = page_names(track, |language| {
        crate::remote_playlists::anonymous_spotify_embed_track(&track.provider_id, language)
    });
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
        Ok(native_artist(name, &search).into_iter().collect::<Vec<_>>())
    };
    let (pages, artists) = tokio::join!(pages, async {
        tokio::time::timeout(TIME_LIMIT, artists)
            .await
            .unwrap_or_else(|_| Err("Original artist names took too long".into()))
    },);
    let (names, ttl) = combine(pages, artists)?;
    store.set_provider_cache(
        CACHE,
        &track.provider_id,
        &json!({"titles":names.titles,"artists":names.artists,"artist":track.artist.trim()}),
        ttl as _,
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn remember_for_test(store: &Store, track: &Track, titles: &[&str], artists: &[&str]) {
    store
        .set_provider_cache(
            CACHE,
            &track.provider_id,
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

    #[test]
    fn a_refused_song_asks_for_its_original_names_once() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("n.sqlite")).unwrap();
        let latin = song();
        assert!(unknown(&store, &latin));
        let mut deezer = latin.clone();
        deezer.provider = "deezer".into();
        assert!(!unknown(&store, &deezer));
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
                page_names(song, |_| {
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
        let pages = page_names(&song, |_| {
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

    #[tokio::test]
    async fn every_page_counts_towards_the_shared_request_budget() {
        use crate::artist_alias_discovery::{charge_request_budget, with_discovery_budget};
        let fetched = std::cell::Cell::new(0);
        let song = song();
        let titles = || {
            page_names(&song, |_| {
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
}
