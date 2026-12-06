//! Public Deezer ISRC crosswalk for playback retrieval.
//!
//! An ISRC names one recording, but a catalog such as MusicBrainz often
//! renders its title or credit differently from the uploads that carry it.
//! Deezer's public `track/isrc:<code>` endpoint (no key) returns a canonical
//! streaming-catalog rendering. Burrata uses it only to build an extra search
//! query and to read the catalog album and track position. It never changes
//! the request Track and never counts as identity proof by itself.
use crate::{models::Track, recording_identity::normalize_isrc, storage::Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{sync::OnceLock, time::Duration};
use tokio::time::Instant;

const ORIGIN: &str = "https://api.deezer.com";
const BODY_LIMIT: usize = 256 * 1024;
const CACHE_NAMESPACE: &str = "playback.deezer-isrc.v1";
const FOUND_TTL_SECONDS: u64 = 30 * 86_400;
const MISSING_TTL_SECONDS: u64 = 7 * 86_400;
/// Deezer allows 50 requests per 5 s; one playback lookup is far below it,
/// and a small spacing keeps bursts from several resolutions polite.
const MIN_REQUEST_INTERVAL: Duration = Duration::from_millis(200);
pub(crate) const FOREGROUND_BUDGET: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CrosswalkRecording {
    pub(crate) deezer_id: u64,
    pub(crate) isrc: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) contributors: Vec<String>,
    pub(crate) album: Option<String>,
    #[serde(default)]
    pub(crate) compilation: bool,
    pub(crate) track_position: Option<u32>,
    pub(crate) disk_number: Option<u32>,
    pub(crate) duration_seconds: u32,
}

fn bounded_text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn positive_u32(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .filter(|value| (1..=10_000).contains(value))
        .map(|value| value as u32)
}

/// Parse one `track/isrc:` response. A Deezer `error` object, a different
/// ISRC or malformed required fields yield `None`.
pub(crate) fn parse(isrc: &str, body: &Value) -> Option<CrosswalkRecording> {
    if body.get("error").is_some() {
        return None;
    }
    let returned = normalize_isrc(body["isrc"].as_str()?)?;
    if returned != isrc {
        return None;
    }
    let deezer_id = body["id"].as_u64().filter(|id| *id > 0)?;
    let duration_seconds = body["duration"]
        .as_u64()
        .filter(|value| (1..=86_400).contains(value))? as u32;
    let title = bounded_text(&body["title"])?;
    let artist = bounded_text(&body["artist"]["name"])?;
    let contributors = body["contributors"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .take(24)
                .filter(|row| matches!(row["role"].as_str(), Some("Main" | "Featured")))
                .filter_map(|row| bounded_text(&row["name"]))
                .collect()
        })
        .unwrap_or_default();
    Some(CrosswalkRecording {
        deezer_id,
        isrc: returned,
        title,
        artist,
        contributors,
        album: bounded_text(&body["album"]["title"]),
        compilation: body["album"]["record_type"]
            .as_str()
            .or_else(|| body["record_type"].as_str())
            .is_some_and(|kind| kind.eq_ignore_ascii_case("compilation")),
        track_position: positive_u32(&body["track_position"]),
        disk_number: positive_u32(&body["disk_number"]),
        duration_seconds,
    })
}

impl CrosswalkRecording {
    /// The crosswalk is used only when its runtime agrees with the request.
    /// One ISRC is occasionally reused for an edit with another length.
    pub(crate) fn consistent_with(&self, track: &Track) -> bool {
        match track
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.)
        {
            Some(requested) => {
                let observed = f64::from(self.duration_seconds);
                (observed - requested).abs() <= 3.0_f64.max(requested.min(observed) * 0.02)
            }
            None => true,
        }
    }

    /// A retrieval query in Deezer's rendering, or `None` when it adds
    /// nothing beyond the request's own planned queries.
    pub(crate) fn search_query(&self, track: &Track) -> Option<String> {
        if track.provenance["manualFields"]["title"] == true || !self.consistent_with(track) {
            return None;
        }
        let query = crate::search_plan::neutralize_search_operators(&format!(
            "{} {}",
            self.artist, self.title
        ));
        if query.len() > 400 || crate::youtube_web_search::safe_query_part(&query).is_err() {
            return None;
        }
        let key = crate::matching::normalize(&query);
        let planned = crate::search_plan::SearchPlan::for_track(track, &[]);
        (!planned
            .queries
            .iter()
            .any(|planned| crate::matching::normalize(&planned.text) == key))
        .then_some(query)
    }
}

pub(crate) use crate::recording_identity::catalog_lookup_isrc as request_isrc;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Lookup {
    Found {
        recording: CrosswalkRecording,
        cached: bool,
    },
    NotFound {
        cached: bool,
    },
}

impl Lookup {
    pub(crate) fn recording(self) -> Option<CrosswalkRecording> {
        match self {
            Self::Found { recording, .. } => Some(recording),
            Self::NotFound { .. } => None,
        }
    }
}

pub(crate) fn cached(store: &Store, isrc: &str) -> Option<Lookup> {
    let value = store
        .get_provider_cache(CACHE_NAMESPACE, isrc)
        .ok()
        .flatten()?;
    if value["found"] == false {
        return Some(Lookup::NotFound { cached: true });
    }
    let recording =
        serde_json::from_value::<CrosswalkRecording>(value["recording"].clone()).ok()?;
    (recording.isrc == isrc).then_some(Lookup::Found {
        recording,
        cached: true,
    })
}

fn pacing() -> &'static tokio::sync::Mutex<Option<Instant>> {
    static NEXT: OnceLock<tokio::sync::Mutex<Option<Instant>>> = OnceLock::new();
    NEXT.get_or_init(Default::default)
}

/// Look up one ISRC with the cache first. Transport errors are not cached.
pub(crate) async fn lookup_with<F, Fut>(store: &Store, isrc: &str, fetch: F) -> Result<Lookup, ()>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<Value, ()>>,
{
    let isrc = normalize_isrc(isrc).ok_or(())?;
    if let Some(found) = cached(store, &isrc) {
        return Ok(found);
    }
    let body = fetch(isrc.clone()).await?;
    let lookup = match parse(&isrc, &body) {
        Some(recording) => {
            let _ = store.set_provider_cache(
                CACHE_NAMESPACE,
                &isrc,
                &serde_json::json!({"found":true,"recording":recording}),
                FOUND_TTL_SECONDS,
            );
            Lookup::Found {
                recording,
                cached: false,
            }
        }
        None if body.get("error").is_some() || body["isrc"].is_string() => {
            let _ = store.set_provider_cache(
                CACHE_NAMESPACE,
                &isrc,
                &serde_json::json!({"found":false}),
                MISSING_TTL_SECONDS,
            );
            Lookup::NotFound { cached: false }
        }
        None => return Err(()),
    };
    Ok(lookup)
}

async fn fetch(isrc: String, deadline: Instant) -> Result<Value, ()> {
    fetch_path(&format!("/track/isrc:{isrc}"), &[], deadline).await
}

/// One paced, bounded GET of a public Deezer API path (no key). Shared with
/// the playlist enrichment job so both respect the same request spacing.
pub(crate) async fn fetch_path(
    path: &str,
    query: &[(&str, String)],
    deadline: Instant,
) -> Result<Value, ()> {
    if !path.starts_with('/') || path.contains("..") || path.contains('?') {
        return Err(());
    }
    {
        let mut next = pacing().lock().await;
        let now = Instant::now();
        let start = next.map_or(now, |next| next.max(now));
        if start >= deadline {
            return Err(());
        }
        *next = Some(start + MIN_REQUEST_INTERVAL);
        drop(next);
        tokio::time::sleep_until(start).await;
    }
    let budget = deadline.saturating_duration_since(Instant::now());
    if budget.is_zero() {
        return Err(());
    }
    static CLIENT: std::sync::LazyLock<Result<reqwest::Client, reqwest::Error>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("Burrata/0.1 (public recording metadata)")
                .build()
        });
    let client = CLIENT.as_ref().map_err(|_| ())?;
    let url = reqwest::Url::parse(&format!("{ORIGIN}{path}")).map_err(|_| ())?;
    let mut response = client
        .get(url)
        .timeout(budget)
        .query(query)
        .send()
        .await
        .map_err(|_| ())?;
    if response.status() != reqwest::StatusCode::OK
        || response
            .content_length()
            .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return Err(());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if bytes.len().saturating_add(chunk.len()) > BODY_LIMIT {
            return Err(());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| ())
}

pub(crate) async fn lookup(store: &Store, isrc: &str, deadline: Instant) -> Result<Lookup, ()> {
    tokio::time::timeout_at(
        deadline,
        lookup_with(store, isrc, |isrc| fetch(isrc, deadline)),
    )
    .await
    .map_err(|_| ())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ISRC: &str = "KRA402100085";

    fn store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&directory.path().join("library.db")).unwrap();
        (directory, store)
    }

    fn blackpink() -> Track {
        Track {
            id: "musicbrainz:b9bcdbe1-9b68-4747-bb11-eba10e10faf1".into(),
            provider: "musicbrainz".into(),
            provider_id: "b9bcdbe1-9b68-4747-bb11-eba10e10faf1".into(),
            title: "뚜두뚜두 (DDU-DU-DDU-DU)".into(),
            artist: "BLACKPINK".into(),
            duration_seconds: Some(241.555),
            isrc: Some(ISRC.into()),
            ..Track::default()
        }
    }

    fn body() -> Value {
        json!({"id":553606402,"isrc":ISRC,"title":"DDU-DU DDU-DU","duration":242,
            "track_position":1,"disk_number":1,
            "artist":{"id":1,"name":"BLACKPINK"},
            "album":{"id":2,"title":"SQUARE UP"},
            "contributors":[{"id":1,"name":"BLACKPINK","role":"Main"}]})
    }

    #[test]
    fn a_search_rows_first_isrc_does_not_hide_other_catalog_codes() {
        let mut track = blackpink();
        track.provenance["catalog"]["isrcs"] = json!([ISRC, "USAAA0000001"]);
        assert_eq!(request_isrc(&track), None);
        track.provenance["catalog"]["isrcs"] = json!([ISRC, "KR-A40-21-00085"]);
        assert_eq!(request_isrc(&track).as_deref(), Some(ISRC));
        track.provenance["catalog"]["isrcs"] = json!(["USAAA0000001"]);
        assert_eq!(request_isrc(&track), None);
    }

    #[tokio::test]
    async fn found_recording_is_cached_and_adds_a_distinct_retrieval_query() {
        let (_directory, store) = store();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let fetch = |code: String| {
            assert_eq!(code, ISRC);
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::ready(Ok(body()))
        };
        let found = lookup_with(&store, "kr-a40-21-00085", fetch).await.unwrap();
        let recording = found.recording().unwrap();
        assert_eq!(recording.album.as_deref(), Some("SQUARE UP"));
        assert_eq!(recording.track_position, Some(1));
        let track = blackpink();
        assert!(recording.consistent_with(&track));
        assert_eq!(
            recording.search_query(&track).as_deref(),
            Some("BLACKPINK DDU-DU DDU-DU")
        );
        let again = lookup_with(&store, ISRC, |_| async {
            if ISRC.is_empty() {
                return Ok(Value::Null);
            }
            panic!("cache must answer")
        })
        .await;
        assert!(matches!(again, Ok(Lookup::Found { cached: true, .. })));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn missing_mismatched_and_inconsistent_crosswalks_add_nothing() {
        let (_directory, store) = store();
        let missing = lookup_with(&store, ISRC, |_| async {
            Ok(json!({"error":{"type":"DataException","message":"no data","code":800}}))
        })
        .await;
        assert_eq!(missing, Ok(Lookup::NotFound { cached: false }));
        assert!(matches!(
            cached(&store, ISRC),
            Some(Lookup::NotFound { cached: true })
        ));
        let mut other = body();
        other["isrc"] = json!("USAAA0000001");
        assert!(parse(ISRC, &other).is_none());
        let (_fresh_directory, fresh) = super::tests::store();
        assert_eq!(
            lookup_with(&fresh, ISRC, |_| async { Err(()) }).await,
            Err(())
        );
        assert!(cached(&fresh, ISRC).is_none());
        let recording = parse(ISRC, &body()).unwrap();
        let mut edit = blackpink();
        edit.duration_seconds = Some(200.);
        assert!(!recording.consistent_with(&edit));
        assert!(recording.search_query(&edit).is_none());
        // The same rendering as the request plans adds no query.
        let mut same = blackpink();
        same.title = "DDU-DU DDU-DU".into();
        assert!(recording.search_query(&same).is_none());
    }

    #[test]
    fn request_isrc_requires_one_unambiguous_code() {
        let mut track = blackpink();
        assert_eq!(request_isrc(&track).as_deref(), Some(ISRC));
        track.isrc = None;
        track.provenance = json!({"catalog":{"isrcs":["KRA402100085","KRA402100085"]}});
        assert_eq!(request_isrc(&track).as_deref(), Some(ISRC));
        track.provenance = json!({"catalog":{"isrcs":["KRA402100085","KRA402100086"]}});
        assert_eq!(request_isrc(&track), None);
    }
}
