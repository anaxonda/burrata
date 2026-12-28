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

/// The original titles of `track`. Each page counts towards the shared request budget.
async fn native_titles<F, Fut>(track: &Track, fetch: F) -> Result<Vec<String>, String>
where
    F: Fn(&'static str) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let pages = futures_util::future::join_all(LANGUAGES.map(|language| {
        let page = crate::artist_alias_discovery::charge_request_budget().map(|()| fetch(language));
        async move { page?.await }
    }))
    .await;
    let mut titles = Vec::new();
    for page in pages {
        if let Some(title) = native_title(track, &page?) {
            if !titles.contains(&title) {
                titles.push(title);
            }
        }
    }
    Ok(titles)
}

/// Look the original names up once, after the Latin ones found nothing playable.
pub(crate) async fn discover(store: &Store, track: &Track) -> Result<(), String> {
    if track.provider != "spotify"
        || track.duration_seconds.is_none()
        || !(wants_title(track) || wants_artist(track))
        || store
            .get_provider_cache(CACHE, &track.provider_id)?
            .is_some()
    {
        return Ok(());
    }
    let titles = async {
        if !wants_title(track) {
            return Ok(Vec::new());
        }
        native_titles(track, |language| {
            crate::remote_playlists::anonymous_spotify_embed_track(&track.provider_id, language)
        })
        .await
    };
    let artists = async {
        if !wants_artist(track) {
            return Ok(Vec::new());
        }
        let name = track.artist.trim();
        let search = crate::artist_alias_discovery::fetch(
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
        .await?;
        Ok(native_artist(name, &search).into_iter().collect::<Vec<_>>())
    };
    let (titles, artists) =
        tokio::time::timeout(TIME_LIMIT, async { tokio::try_join!(titles, artists) })
            .await
            .map_err(|_| "Original names took too long".to_owned())??;
    let ttl = if titles.is_empty() && artists.is_empty() {
        NOTHING_TTL
    } else {
        FOUND_TTL
    };
    store.set_provider_cache(
        CACHE,
        &track.provider_id,
        &json!({"titles":titles,"artists":artists,"artist":track.artist.trim()}),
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
            native_titles(&song, |_| {
                fetched.set(fetched.get() + 1);
                async { Ok(json!({"title":"그래 걷자","duration":228893})) }
            })
        };
        let (found, stats) = with_discovery_budget(titles()).await;
        assert_eq!(found.unwrap(), ["그래 걷자"]);
        assert_eq!((stats.requests, fetched.get()), (3, 3));
        fetched.set(0);
        let (found, stats) = with_discovery_budget(async {
            for _ in 0..23 {
                charge_request_budget().unwrap();
            }
            titles().await
        })
        .await;
        assert!(found.is_err());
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
