//! Cover lookup for songs announced by generic radio stations.
//!
//! Only an exact artist+title match (case, accent, punctuation and
//! feat./remaster-suffix folded) is accepted, so a wrong cover is never shown.
//! Results, including misses, are cached per (artist, title).

use crate::storage::Store;
use burrata_core::recording_identity::search_fold;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{future::Future, time::Duration};

const CACHE: &str = "radio.song-artwork.v1";
const RECORDING_CACHE: &str = "song-artwork.recording.v1";
const HIT_TTL_SECONDS: u64 = 30 * 24 * 3600;
const MISS_TTL_SECONDS: u64 = 24 * 3600;
const MAX_BODY: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    artist: String,
    title: String,
    album: String,
    album_artist: Option<String>,
    cover: String,
}

fn strip_credit_suffix(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let mut end = raw.len();
    for marker in [
        " feat.",
        " feat ",
        " featuring ",
        " ft.",
        " ft ",
        " (feat",
        " [feat",
        " (ft",
        " [ft",
    ] {
        if let Some(i) = lower.find(marker) {
            end = end.min(i);
        }
    }
    raw[..end].trim().to_owned()
}

const VERSION_WORDS: &[&str] = &[
    "remaster",
    "remastered",
    "single version",
    "album version",
    "mono",
    "stereo",
    "radio edit",
    "original version",
];

fn is_version_note(note: &str) -> bool {
    let note = note.trim().to_lowercase();
    VERSION_WORDS.iter().any(|w| note.contains(w))
        && !["remix", "live", "acoustic", "demo", "instrumental", "cover"]
            .iter()
            .any(|w| note.contains(w))
}

/// Drops "(feat. X)", "(2011 Remaster)", " - Remastered 2011" and the like,
/// but never "(Remix)", "(Live)" or other different recordings.
fn fold_title(raw: &str) -> String {
    let mut text = raw.trim().to_owned();
    loop {
        let trimmed = text.trim_end().to_owned();
        let bracket = [('(', ')'), ('[', ']')]
            .into_iter()
            .find_map(|(open, close)| {
                if trimmed.ends_with(close) {
                    trimmed
                        .rfind(open)
                        .map(|i| (i, trimmed[i + 1..trimmed.len() - 1].to_owned()))
                } else {
                    None
                }
            });
        match bracket {
            Some((i, note))
                if is_version_note(&note)
                    || note.trim().to_lowercase().starts_with("feat")
                    || note.trim().to_lowercase().starts_with("ft") =>
            {
                text = trimmed[..i].trim_end().to_owned();
            }
            _ => break,
        }
    }
    if let Some(i) = text.rfind(" - ") {
        if is_version_note(&text[i + 3..]) {
            text.truncate(i);
        }
    }
    search_fold(&strip_credit_suffix(&text))
}

fn fold_artist(raw: &str) -> String {
    search_fold(&strip_credit_suffix(raw))
}

fn is_compilation_album(album: &str, album_artist: Option<&str>) -> bool {
    if album_artist.is_some_and(|a| {
        let a = a.trim().to_lowercase();
        a == "various artists" || a == "various"
    }) {
        return true;
    }
    let album = album.to_lowercase();
    [
        "greatest hits",
        "best of",
        "the best",
        "hits",
        "compilation",
        "collection",
        "anthology",
        "essential",
        "now that",
        "playlist",
        "ultimate",
        "singles",
        "soundtrack",
        "karaoke",
        "tribute",
        "number ones",
        "# 1",
        "#1",
    ]
    .iter()
    .any(|marker| album.contains(marker))
}

fn https_cover_host_ok(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|host| {
            ["dzcdn.net", "mzstatic.com"]
                .iter()
                .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
        })
}

/// Picks the best exact-match cover; studio albums beat compilations.
fn choose_ranked(
    candidates: Vec<Candidate>,
    artist: &str,
    title: &str,
    allow_various: bool,
) -> Option<(String, bool)> {
    let want_artist = fold_artist(artist);
    let want_title = fold_title(title);
    if want_artist.is_empty() || want_title.is_empty() {
        return None;
    }
    let mut studio = None;
    let mut compilation = None;
    for c in candidates {
        if fold_artist(&c.artist) != want_artist
            || fold_title(&c.title) != want_title
            || !https_cover_host_ok(&c.cover)
        {
            continue;
        }
        if !allow_various
            && c.album_artist.as_deref().is_some_and(|a| {
                let a = a.trim().to_lowercase();
                a == "various artists" || a == "various"
            })
        {
            continue;
        }
        if is_compilation_album(&c.album, c.album_artist.as_deref()) {
            compilation.get_or_insert(c.cover);
        } else {
            studio.get_or_insert(c.cover);
        }
    }
    studio
        .map(|url| (url, true))
        .or_else(|| compilation.map(|url| (url, false)))
}

#[cfg(test)]
fn choose(
    candidates: Vec<Candidate>,
    artist: &str,
    title: &str,
    allow_various: bool,
) -> Option<String> {
    choose_ranked(candidates, artist, title, allow_various).map(|(url, _)| url)
}

fn deezer_candidates(body: &Value) -> Vec<Candidate> {
    body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let cover = item["album"]["cover_xl"]
                .as_str()
                .or_else(|| item["album"]["cover_big"].as_str())?;
            Some(Candidate {
                artist: item["artist"]["name"].as_str()?.to_owned(),
                title: item["title"].as_str()?.to_owned(),
                album: item["album"]["title"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                album_artist: None,
                cover: cover.to_owned(),
            })
        })
        .collect()
}

fn itunes_candidates(body: &Value) -> Vec<Candidate> {
    body["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let small = item["artworkUrl100"].as_str()?;
            let cover = small.replace("100x100bb", "600x600bb");
            Some(Candidate {
                artist: item["artistName"].as_str()?.to_owned(),
                title: item["trackName"].as_str()?.to_owned(),
                album: item["collectionName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                album_artist: item["collectionArtistName"].as_str().map(str::to_owned),
                cover,
            })
        })
        .collect()
}

fn deezer_url(artist: &str, title: &str) -> String {
    let mut url = url::Url::parse("https://api.deezer.com/search").unwrap();
    url.query_pairs_mut()
        .append_pair("q", &format!("artist:\"{artist}\" track:\"{title}\""))
        .append_pair("limit", "25");
    url.into()
}

fn itunes_url(artist: &str, title: &str) -> String {
    let mut url = url::Url::parse("https://itunes.apple.com/search").unwrap();
    url.query_pairs_mut()
        .append_pair("term", &format!("{artist} {title}"))
        .append_pair("entity", "song")
        .append_pair("limit", "25");
    url.into()
}

async fn fetch_json(url: String) -> Option<Value> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|n| n as usize > MAX_BODY)
    {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.len() > MAX_BODY {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Looks up a cover for `artist` - `title`, using the cache first.
pub async fn lookup_song_artwork(store: &Store, artist: &str, title: &str) -> Option<String> {
    // Retry only transport failures, once. Clean misses remain cached.
    lookup_song_artwork_with(store, artist, title, |url| async move {
        if let Some(body) = fetch_json(url.clone()).await {
            return Some(body);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        fetch_json(url).await
    })
    .await
}

/// `fetch` returns the parsed JSON of a GET, or None on any failure. A failed
/// fetch is not cached (only a clean "no exact match" is).
pub async fn lookup_song_artwork_with<F, Fut>(
    store: &Store,
    artist: &str,
    title: &str,
    fetch: F,
) -> Option<String>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    lookup_with(Some(store), artist, title, fetch, false).await
}

/// Last-resort recording search for library tracks whose album cover cannot be
/// found: the same exact artist+title rule, but a compilation or soundtrack
/// credited to "Various Artists" is accepted (after studio albums).
pub async fn lookup_recording_artwork(store: &Store, artist: &str, title: &str) -> Option<String> {
    lookup_recording_artwork_with(store, artist, title, fetch_json).await
}

pub async fn lookup_recording_artwork_with<F, Fut>(
    store: &Store,
    artist: &str,
    title: &str,
    fetch: F,
) -> Option<String>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    lookup_with(Some(store), artist, title, fetch, true).await
}

pub async fn public_recording_artwork(artist: &str, title: &str) -> Option<String> {
    lookup_with(None, artist, title, fetch_json, true).await
}

async fn lookup_with<F, Fut>(
    store: Option<&Store>,
    artist: &str,
    title: &str,
    fetch: F,
    allow_various: bool,
) -> Option<String>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    let cache = if allow_various {
        RECORDING_CACHE
    } else {
        CACHE
    };
    let (artist, title) = (artist.trim(), title.trim());
    let key = format!(
        "{:x}",
        Sha256::digest(format!("{}\n{}", fold_artist(artist), fold_title(title)).as_bytes())
    );
    if fold_artist(artist).is_empty() || fold_title(title).is_empty() {
        return None;
    }
    if let Some(cached) =
        store.and_then(|store| store.get_provider_cache(cache, &key).ok().flatten())
    {
        return cached["url"].as_str().map(str::to_owned);
    }
    let mut complete = true;
    let mut found = None;
    for (url, parse) in [
        (
            deezer_url(artist, title),
            deezer_candidates as fn(&Value) -> Vec<Candidate>,
        ),
        (itunes_url(artist, title), itunes_candidates),
    ] {
        match fetch(url).await {
            Some(body) => {
                if let Some((cover, studio)) =
                    choose_ranked(parse(&body), artist, title, allow_various)
                {
                    if studio {
                        found = Some(cover);
                        break;
                    }
                    found.get_or_insert(cover);
                }
            }
            None => complete = false,
        }
    }
    if let Some(store) = store.filter(|_| found.is_some() || complete) {
        let ttl = if found.is_some() {
            HIT_TTL_SECONDS
        } else {
            MISS_TTL_SECONDS
        };
        let _ = store.set_provider_cache(cache, &key, &serde_json::json!({ "url": found }), ttl);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("a.sqlite")).unwrap();
        (dir, store)
    }

    fn deezer(items: Value) -> Value {
        json!({ "data": items })
    }
    fn dz(artist: &str, title: &str, album: &str, cover: &str) -> Value {
        json!({"artist":{"name":artist},"title":title,"album":{"title":album,"cover_xl":cover}})
    }

    #[test]
    fn folding_ignores_case_accents_and_version_notes_but_not_remixes() {
        assert_eq!(
            fold_title("The Perfect Drug (2017 Remaster)"),
            fold_title("the perfect drug")
        );
        assert_eq!(fold_title("Café - Remastered 2011"), fold_title("cafe"));
        assert_eq!(fold_title("Song (feat. Someone)"), fold_title("Song"));
        assert_ne!(fold_title("Song (Remix)"), fold_title("Song"));
        assert_ne!(fold_title("Song (Live)"), fold_title("Song"));
        assert_eq!(fold_artist("Beyoncé feat. Jay-Z"), fold_artist("beyonce"));
    }

    #[test]
    fn exact_match_prefers_studio_album_and_rejects_near_misses() {
        let body = deezer(json!([
            dz(
                "Nine Inch Nails",
                "The Perfect Drug (Remix)",
                "Remixes",
                "https://cdn-images.dzcdn.net/a/xl.jpg"
            ),
            dz(
                "Nine Inch Nails Tribute",
                "The Perfect Drug",
                "Other",
                "https://cdn-images.dzcdn.net/b/xl.jpg"
            ),
            dz(
                "Nine Inch Nails",
                "The Perfect Drug",
                "Greatest Hits",
                "https://cdn-images.dzcdn.net/c/xl.jpg"
            ),
            dz(
                "nine inch nails",
                "The Perfect Drug - Remastered",
                "Lost Highway",
                "https://cdn-images.dzcdn.net/d/xl.jpg"
            ),
        ]));
        assert_eq!(
            choose(
                deezer_candidates(&body),
                "Nine Inch Nails",
                "The Perfect Drug",
                false
            ),
            Some("https://cdn-images.dzcdn.net/d/xl.jpg".into())
        );
        let only_near = deezer(json!([dz(
            "Other",
            "The Perfect Drug",
            "X",
            "https://cdn-images.dzcdn.net/e/xl.jpg"
        )]));
        assert_eq!(
            choose(
                deezer_candidates(&only_near),
                "Nine Inch Nails",
                "The Perfect Drug",
                false
            ),
            None
        );
    }

    #[test]
    fn non_https_or_foreign_cover_hosts_and_various_artists_are_rejected() {
        let body = deezer(json!([
            dz("A", "T", "Alb", "http://cdn-images.dzcdn.net/a.jpg"),
            dz("A", "T", "Alb", "https://evil.example/a.jpg"),
        ]));
        assert_eq!(choose(deezer_candidates(&body), "A", "T", false), None);
        let it = json!({"results":[{"artistName":"A","trackName":"T","collectionName":"Now","collectionArtistName":"Various Artists","artworkUrl100":"https://is1-ssl.mzstatic.com/x/100x100bb.jpg"}]});
        assert_eq!(choose(itunes_candidates(&it), "A", "T", false), None);
        let it = json!({"results":[{"artistName":"A","trackName":"T","collectionName":"Alb","collectionArtistName":"A","artworkUrl100":"https://is1-ssl.mzstatic.com/x/100x100bb.jpg"}]});
        assert_eq!(
            choose(itunes_candidates(&it), "A", "T", false),
            Some("https://is1-ssl.mzstatic.com/x/600x600bb.jpg".into())
        );
    }

    #[tokio::test]
    async fn recording_search_accepts_exact_soundtrack_compilation_only() {
        let (_dir, store) = store();
        let it = json!({"results":[
            {"artistName":"The Smiths","trackName":"Please, Please, Please, Let Me Get What I Want","collectionName":"Pretty In Pink (Original Motion Picture Soundtrack)","collectionArtistName":"Various Artists","artworkUrl100":"https://is1-ssl.mzstatic.com/x/100x100bb.jpg"},
            {"artistName":"Other Band","trackName":"Please, Please, Please, Let Me Get What I Want","collectionName":"Elsewhere","collectionArtistName":"Other Band","artworkUrl100":"https://is1-ssl.mzstatic.com/y/100x100bb.jpg"}
        ]});
        let fetch = |url: String| {
            let body = url.contains("itunes").then(|| it.clone());
            async move { body.or(Some(json!({"data":[]}))) }
        };
        let found = lookup_recording_artwork_with(
            &store,
            "The Smiths",
            "Please, Please, Please, Let Me Get What I Want",
            fetch,
        )
        .await;
        assert_eq!(
            found.as_deref(),
            Some("https://is1-ssl.mzstatic.com/x/600x600bb.jpg")
        );
        // A guest miss must remain a miss even with a matching host cache hit.
        assert_eq!(
            lookup_with(
                None,
                "The Smiths",
                "Please, Please, Please, Let Me Get What I Want",
                |_| async { Some(json!({"data":[],"results":[]})) },
                true
            )
            .await,
            None
        );
        // The radio lookup keeps rejecting Various Artists credits.
        let radio = lookup_song_artwork_with(
            &store,
            "The Smiths",
            "Please, Please, Please, Let Me Get What I Want",
            fetch,
        )
        .await;
        assert_eq!(radio, None);
        // A mismatched title or artist never gets a cover.
        for (artist, title) in [("The Smiths", "Please Please"), ("Other", "Unknown")] {
            assert_eq!(
                lookup_recording_artwork_with(&store, artist, title, fetch).await,
                None
            );
        }
    }

    #[tokio::test]
    async fn lookup_caches_hits_and_clean_misses_but_not_failures() {
        let (_dir, store) = store();
        let calls = AtomicUsize::new(0);
        let hit = deezer(json!([dz(
            "A",
            "T",
            "Alb",
            "https://cdn-images.dzcdn.net/a/xl.jpg"
        )]));
        let fetch = |_url: String| {
            calls.fetch_add(1, Ordering::SeqCst);
            let hit = hit.clone();
            async move { Some(hit) }
        };
        assert_eq!(
            lookup_song_artwork_with(&store, "A", "T", &fetch).await,
            Some("https://cdn-images.dzcdn.net/a/xl.jpg".into())
        );
        assert_eq!(
            lookup_song_artwork_with(&store, "a", "t (2020 remaster)", &fetch).await,
            Some("https://cdn-images.dzcdn.net/a/xl.jpg".into())
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let miss_calls = AtomicUsize::new(0);
        let empty = |_url: String| {
            miss_calls.fetch_add(1, Ordering::SeqCst);
            async { Some(json!({"data":[],"results":[]})) }
        };
        assert_eq!(
            lookup_song_artwork_with(&store, "B", "U", &empty).await,
            None
        );
        assert_eq!(
            lookup_song_artwork_with(&store, "B", "U", &empty).await,
            None
        );
        assert_eq!(
            miss_calls.load(Ordering::SeqCst),
            2,
            "one lookup tried both providers, then cached"
        );

        let fail_calls = AtomicUsize::new(0);
        let fail = |_url: String| {
            fail_calls.fetch_add(1, Ordering::SeqCst);
            async { None }
        };
        assert_eq!(
            lookup_song_artwork_with(&store, "C", "V", &fail).await,
            None
        );
        assert_eq!(
            lookup_song_artwork_with(&store, "C", "V", &fail).await,
            None
        );
        assert_eq!(
            fail_calls.load(Ordering::SeqCst),
            4,
            "failures are not cached"
        );
    }

    #[tokio::test]
    async fn metadata_regression_studio_beats_earlier_compilation() {
        let (_dir, store) = store();
        let fetch = |url: String| async move {
            if url.starts_with("https://api.deezer.com/") {
                Some(deezer(json!([dz(
                    "A",
                    "T",
                    "Greatest Hits",
                    "https://cdn-images.dzcdn.net/a/xl.jpg"
                )])))
            } else {
                Some(
                    json!({"results":[{"artistName":"A","trackName":"T","collectionName":"Studio","artworkUrl100":"https://is1-ssl.mzstatic.com/x/100x100bb.jpg"}]}),
                )
            }
        };
        assert_eq!(
            lookup_song_artwork_with(&store, "A", "T", fetch).await,
            Some("https://is1-ssl.mzstatic.com/x/600x600bb.jpg".into())
        );
    }

    #[tokio::test]
    async fn itunes_is_used_when_deezer_has_no_exact_match() {
        let (_dir, store) = store();
        let fetch = |url: String| async move {
            if url.starts_with("https://api.deezer.com/") {
                Some(json!({"data":[]}))
            } else {
                Some(
                    json!({"results":[{"artistName":"A","trackName":"T","collectionName":"Alb","artworkUrl100":"https://is1-ssl.mzstatic.com/x/100x100bb.jpg"}]}),
                )
            }
        };
        assert_eq!(
            lookup_song_artwork_with(&store, "A", "T", fetch).await,
            Some("https://is1-ssl.mzstatic.com/x/600x600bb.jpg".into())
        );
    }
}
