//! Identity-aware artist discovery and cached provider pages.
//!
//! MusicBrainz is the primary identity source. Discogs results remain separate
//! provider identities until a provider URL explicitly cross-links them.
use crate::lastfm_read;
pub use crate::spotify_mb_crosswalk::ReleaseOccurrence;
use crate::spotify_mb_crosswalk::{
    exact_release_id, normalize_musicbrainz_release, normalize_url_relations, resolve_occurrence,
    spotify_track_occurrence_count, valid_mbid as valid_crosswalk_mbid, valid_spotify_id,
    validate_spotify_target,
};
use crate::{
    catalog_artist_crosswalk, matching,
    models::{Candidate, Chapter, Track},
    youtube_music::catalog as youtube_music_catalog,
    Store,
};
pub use burrata_core::artist_ref::ArtistRef;
use reqwest::{header, Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

mod biography_links;
mod catalog_search;
mod copy;
mod discogs_history;
mod period;
mod places;
mod works;
pub use biography_links::BiographyArtistLink;
use catalog_search::{Kind, Mode};
use copy::{temporary, BUSY};
pub use discogs_history::{
    DiscogsHistoryError, DiscogsMasterVersion, DiscogsMasterVersions, DiscogsMasterVersionsRequest,
};
pub use period::{
    PeriodError, PeriodKind, PeriodPage, PeriodQuery, PeriodRelease, MAX_PERIOD_OFFSET,
    MAX_PERIOD_PAGE,
};
pub use places::{
    parse_artist_place, ArtistArea, ArtistPlace, PlaceError, PlaceGenre, PlaceRelationship,
    MAX_PLACE_OFFSET, MAX_PLACE_PAGE, MAX_POPULARITY_ARTISTS,
};
pub use works::{WorksError, MAX_WORK_OFFSET, MAX_WORK_PAGE};

const MUSICBRAINZ: &str = "https://musicbrainz.org/ws/2";
const DISCOGS: &str = "https://api.discogs.com";
const WIKIDATA: &str = "https://query.wikidata.org/sparql";
const LISTENBRAINZ: &str = "https://api.listenbrainz.org/1";
const LASTFM: &str = "https://ws.audioscrobbler.com/2.0/";
const COVER_ART: &str = "https://coverartarchive.org";
const MONOCHROME: &str = "https://tracks.monochrome.st";
const PAGE_SIZE: u32 = 25;
const ARTIST_LIST_PAGE_SIZE: u32 = 100;
const OFFICIAL_TRACKS_INC: &str = "artist-credits+labels+recordings+media+isrcs+release-groups+url-rels+recording-level-rels+work-level-rels+artist-rels+work-rels+event-rels+place-rels";
const SEARCH_TTL: u64 = 60 * 60;
const PROFILE_TTL: u64 = 24 * 60 * 60;
const ARTWORK_CHAIN_CACHE: &str = "artists.portrait.chain.v1";
const ARTWORK_NEGATIVE_TTL: u64 = 6 * 60 * 60;
const LIST_TTL: u64 = 6 * 60 * 60;
const LASTFM_RECORDING_PROOF_CACHE: &str = "artists.lastfm-recording.verified.v1";
const LASTFM_RECORDING_PROOF_TTL: u64 = 30 * 24 * 60 * 60;
const LASTFM_ARTIST_RETRY_CACHE: &str = "artists.lastfm-artist.retry.v1";
const MUSICBRAINZ_RELEASE_GROUP_SEARCH_CACHE: &str = "albums.search.musicbrainz.v2";

/// An explicit MusicBrainz alias match folds casing and canonical Unicode
/// composition only. It never transliterates or removes punctuation/accents.
/// Plain text is also searched as an exact alias phrase, so a Latin spelling finds an artist
/// whose primary name is in another script ("Fairuz" -> فيروز). Queries that already use
/// Lucene syntax are sent unchanged.
pub(crate) fn musicbrainz_artist_query_with_aliases(query: &str) -> String {
    let plain = !query.is_empty()
        && !query.chars().any(|c| {
            matches!(
                c,
                '"' | '\\'
                    | ':'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '^'
                    | '~'
                    | '*'
                    | '?'
                    | '!'
                    | '/'
                    | '+'
                    | '|'
                    | '&'
            )
        })
        && !query
            .split_whitespace()
            .any(|word| matches!(word, "AND" | "OR" | "NOT") || word.starts_with('-'));
    if plain {
        format!("({query}) OR alias:\"{query}\"")
    } else {
        query.to_owned()
    }
}

pub(crate) fn parse_deezer_release_evidence(
    data: &Value,
) -> Vec<crate::catalog_artist_corroboration::ReleaseEvidence> {
    data["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let title = row["title"].as_str()?.trim();
            (!title.is_empty()).then(|| crate::catalog_artist_corroboration::ReleaseEvidence {
                title: title.to_owned(),
                year: row["release_date"]
                    .as_str()
                    .and_then(|date| date.get(..4))
                    .and_then(|year| year.parse().ok()),
                track_count: row["nb_tracks"].as_u64().and_then(|n| n.try_into().ok()),
                single: row["record_type"].as_str() == Some("single"),
            })
        })
        .take(100)
        .collect()
}

pub fn exact_musicbrainz_alias(name: &str, alias: &str) -> bool {
    let normalizer = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    !name.trim().is_empty()
        && normalizer.normalize(&name.trim().to_lowercase())
            == normalizer.normalize(&alias.trim().to_lowercase())
}

pub(crate) fn vetted_musicbrainz_alias(value: &Value) -> Option<&str> {
    if value["ended"].as_bool() == Some(true)
        || value["type"]
            .as_str()
            .is_some_and(|kind| kind != "Artist name")
    {
        return None;
    }
    value["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty() && name.chars().count() <= 120)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistNameAlias {
    pub name: String,
    pub locale: Option<String>,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistSearchResult {
    pub artist: ArtistRef,
    pub name: String,
    pub image_url: Option<String>,
    pub sort_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub name_aliases: Vec<ArtistNameAlias>,
    pub disambiguation: Option<String>,
    pub artist_type: Option<String>,
    pub country: Option<String>,
    pub begin_date: Option<String>,
    pub end_date: Option<String>,
    pub score: Option<f64>,
    pub source_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistSearchPage {
    pub query: String,
    pub page: u32,
    pub page_size: u32,
    pub total: Option<u32>,
    pub has_more: bool,
    pub results: Vec<ArtistSearchResult>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistExternalLink {
    pub label: String,
    pub url: String,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistCredit {
    pub name: String,
    pub artist: Option<ArtistRef>,
    /// Provider role text is preserved verbatim (for example, `Remixer` or `Producer`).
    pub role: String,
    pub credited_as: Option<String>,
    pub join_phrase: Option<String>,
    pub source_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistReleaseTrack {
    pub position: Option<String>,
    pub title: String,
    pub source_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistReleaseRef {
    pub release: ArtistRef,
    pub title: String,
    pub year: Option<u32>,
    pub release_date: Option<String>,
    pub country: Option<String>,
    pub label: Option<String>,
    pub catalog_number: Option<String>,
    pub format: Option<String>,
    pub primary_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary_types: Vec<String>,
    pub track_count: Option<u32>,
    #[serde(default)]
    pub tracks: Vec<ArtistReleaseTrack>,
    #[serde(default)]
    pub artwork_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identity_links: Vec<String>,
    pub source_url: String,
    pub credits: Vec<ArtistCredit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistReleasePage {
    pub artist: ArtistRef,
    pub items: Vec<ArtistReleaseRef>,
    pub next_cursor: Option<String>,
    pub source_coverage: Vec<ArtistSourceCoverage>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AlbumSearchPage {
    pub items: Vec<ArtistReleaseRef>,
    pub next_page: Option<u32>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistTrackPage {
    pub artist: ArtistRef,
    pub items: Vec<Track>,
    pub next_cursor: Option<String>,
    pub source: String,
    pub warnings: Vec<String>,
    /// A page from an older or slimmer producer may leave this out; the UI reads only `false` as "no search".
    #[serde(default = "catalog_search_available_default")]
    pub catalog_search_available: bool,
}

fn catalog_search_available_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistCollaboration {
    pub credits: Vec<ArtistCredit>,
    pub description: Option<String>,
    pub title: Option<String>,
    pub date: Option<String>,
    #[serde(default)]
    pub attributes: Vec<String>,
    pub source_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistCollaborationPage {
    pub artist: ArtistRef,
    pub items: Vec<ArtistCollaboration>,
    pub next_cursor: Option<String>,
    pub source_coverage: Vec<ArtistSourceCoverage>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistProfile {
    pub artist: ArtistSearchResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub begin_area: Option<ArtistArea>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub associated_area: Option<ArtistArea>,
    pub biography: Option<String>,
    pub biography_source: Option<String>,
    /// Names for ID-only Discogs references in the biography (`a104680` ->
    /// artist name, `r`/`m` -> title, `l` -> label name). Absent when none resolved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub biography_entities: BTreeMap<String, String>,
    pub image_url: Option<String>,
    /// Every biography the profile load already fetched (source ids such as
    /// "wikipedia", "discogs"). The frontend picks one by the user's source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub biographies: Vec<ArtistBiographyOption>,
    /// Every photo the profile load already found (source ids such as "discogs").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ArtistImageOption>,
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub source_tags: Vec<ArtistTag>,
    pub aliases: Vec<String>,
    pub links: Vec<ArtistExternalLink>,
    pub top_tracks: Vec<Track>,
    pub releases: ArtistReleasePage,
    pub discogs_available: bool,
    pub lastfm_available: bool,
    pub source_coverage: Vec<ArtistSourceCoverage>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistBiographyOption {
    pub source: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistImageOption {
    pub source: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistTag {
    pub name: String,
    pub provider: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtistSourceCoverage {
    pub provider: String,
    pub status: String,
    pub detail: String,
    pub source_url: Option<String>,
}

/// Credentials are read by the application connection manager and passed in only
/// for the current request. They are never persisted in artist cache keys or payloads.
#[derive(Debug, Clone, Default)]
pub struct ArtistCredentials {
    pub discogs_token: Option<String>,
    pub lastfm_api_key: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone)]
struct Endpoints {
    musicbrainz: String,
    #[cfg(any(test, feature = "test-support"))]
    lidarr: String,
    discogs: String,
    lastfm: String,
    cover_art: String,
    monochrome: String,
    wikidata: String,
    listenbrainz: String,
}

#[derive(Clone)]
pub struct ArtistService {
    store: Arc<Store>,
    client: Client,
    endpoints: Endpoints,
    search_backoff: Arc<std::sync::Mutex<catalog_search::Backoff>>,
    official_refusing: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    /// Woken at every official refusal, before any retry.
    official_refusal: Arc<tokio::sync::Notify>,
    requests: Arc<
        tokio::sync::Mutex<
            std::collections::HashMap<[u8; 32], std::sync::Weak<tokio::sync::Mutex<()>>>,
        >,
    >,
}

impl ArtistService {
    pub fn new(store: Arc<Store>) -> Result<Self, String> {
        let client = Client::builder()
            .user_agent(format!(
                "{} (https://github.com/anaxonda/burrata)",
                crate::env::user_agent(crate::tools::app_version())
            ))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|error| format!("Could not create artist metadata client: {error}"))?;
        Ok(Self {
            store,
            client,
            requests: Arc::default(),
            search_backoff: Arc::default(),
            official_refusing: Arc::default(),
            official_refusal: Arc::default(),
            endpoints: Endpoints {
                musicbrainz: MUSICBRAINZ.into(),
                #[cfg(test)]
                lidarr: "http://127.0.0.1:1/".into(),
                #[cfg(all(feature = "test-support", not(test)))]
                lidarr: crate::lidarr_metadata::BASE.into(),
                discogs: DISCOGS.into(),
                lastfm: LASTFM.into(),
                cover_art: COVER_ART.into(),
                monochrome: MONOCHROME.into(),
                wikidata: WIKIDATA.into(),
                listenbrainz: LISTENBRAINZ.into(),
            },
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn use_artist_fixture_endpoints(&mut self, origin: &str) {
        self.endpoints.musicbrainz = format!("{origin}/ws/2");
        self.endpoints.monochrome = origin.to_owned();
        self.endpoints.discogs = origin.to_owned();
        self.endpoints.lidarr = format!("{origin}/lidarr/");
        self.endpoints.wikidata = format!("{origin}/sparql");
        self.endpoints.listenbrainz = format!("{origin}/1");
    }

    async fn get_json(
        &self,
        namespace: &str,
        cache_key: &str,
        url: Url,
        ttl: u64,
        discogs_token: Option<&str>,
    ) -> Result<Value, String> {
        self.get_json_with_cache_check(namespace, cache_key, url, ttl, discogs_token, |_| true)
            .await
    }

    async fn get_json_with_cache_check(
        &self,
        namespace: &str,
        cache_key: &str,
        url: Url,
        ttl: u64,
        discogs_token: Option<&str>,
        cacheable: impl Fn(&Value) -> bool,
    ) -> Result<Value, String> {
        let cached = || {
            self.store
                .get_provider_cache(namespace, cache_key)
                .map(|value| value.filter(&cacheable))
        };
        if let Some(value) = cached()? {
            return Ok(value);
        }
        // Identical profile/tab requests share one cache fill. Weak entries
        // disappear after completion; there is no worker, timer, or task cache.
        let key: [u8; 32] =
            Sha256::digest(format!("{namespace}\0{cache_key}\0{url}").as_bytes()).into();
        let gate = {
            let mut requests = self.requests.lock().await;
            requests.retain(|_, request| request.strong_count() > 0);
            if let Some(gate) = requests.get(&key).and_then(std::sync::Weak::upgrade) {
                gate
            } else {
                if requests.len() >= 128 {
                    return Err("Too many catalog requests; try again shortly".into());
                }
                let gate = Arc::new(tokio::sync::Mutex::new(()));
                requests.insert(key, Arc::downgrade(&gate));
                gate
            }
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let _guard = tokio::time::timeout_at(deadline, gate.lock())
            .await
            .map_err(|_| "Catalog request timed out; try again".to_owned())?;
        if let Some(value) = cached()? {
            return Ok(value);
        }
        let value = tokio::time::timeout_at(
            deadline,
            self.get_json_uncached(namespace, url, discogs_token),
        )
        .await
        .map_err(|_| "Catalog request timed out; try again".to_owned())??;
        // A cache write must never discard a valid provider response.
        if cacheable(&value) {
            let _ = self
                .store
                .set_provider_cache(namespace, cache_key, &value, ttl);
        }
        Ok(value)
    }

    async fn get_json_uncached(
        &self,
        namespace: &str,
        url: Url,
        discogs_token: Option<&str>,
    ) -> Result<Value, String> {
        let rate_target = if namespace.starts_with("artists.places.musicbrainz.") {
            Some("musicbrainz-places")
        } else if matches!(
            namespace,
            "artists.search.musicbrainz" | MUSICBRAINZ_RELEASE_GROUP_SEARCH_CACHE
        ) {
            Some("musicbrainz-search")
        } else if namespace.contains("musicbrainz") {
            Some("musicbrainz")
        } else if namespace == discogs_history::CACHE {
            Some("discogs-history")
        } else if namespace.contains("discogs") {
            Some("discogs")
        } else if namespace.ends_with(".lastfm") {
            Some("lastfm")
        } else {
            None
        };
        let result = self
            .send_json_with_status(
                rate_target,
                url,
                namespace.contains("monochrome"),
                discogs_token,
            )
            .await
            .map_err(|(_, error)| error);
        if rate_target.is_some_and(|target| target.starts_with("musicbrainz")) {
            match &result {
                Ok(_) => self.note_official(false),
                Err(error) if temporary(error) => self.note_official(true),
                Err(_) => {}
            }
        }
        result
    }

    async fn send_json_with_status(
        &self,
        rate_target: Option<&str>,
        url: Url,
        monochrome_error_label: bool,
        discogs_token: Option<&str>,
    ) -> Result<Value, (Option<u16>, String)> {
        let mut last_error = String::new();
        #[cfg(test)]
        crate::test_support::assert_loopback(&url);
        let mut last_status = None;
        let musicbrainz = rate_target.is_some_and(|target| target.starts_with("musicbrainz"));
        // Place lookups run inside a total time limit, so they wait less.
        let places = rate_target == Some("musicbrainz-places");
        let mut waited = 0u64;
        let retry = !matches!(rate_target, Some("musicbrainz-search" | "discogs-history"));
        let client = if matches!(rate_target, Some("musicbrainz-places" | "discogs-history")) {
            places::public_client().map_err(|_| (None, "Catalog temporarily unavailable".into()))?
        } else {
            &self.client
        };
        for attempt in 0..3 {
            let catalog = match url.host_str() {
                Some("ws.audioscrobbler.com") => Some("lastfm"),
                Some("api.discogs.com") => Some("discogs"),
                _ => rate_target.filter(|p| matches!(*p, "discogs" | "lastfm")),
            };
            if let Some(provider) = catalog.filter(|_| burrata_store::storage::is_guest_call()) {
                if !catalog_budget(provider).admit(std::time::Instant::now()) {
                    return Err((None, "Catalog temporarily unavailable".into()));
                }
            }
            // Loopback fixtures must not spend their request budgets queued
            // behind unrelated tests sharing the production provider limits.
            #[cfg(not(test))]
            match rate_target {
                Some("musicbrainz" | "musicbrainz-search" | "musicbrainz-places") => {
                    musicbrainz_rate_limit().await
                }
                Some("discogs" | "discogs-history") => {
                    discogs_rate_limit().await.map_err(|e| (None, e))?
                }
                _ => {}
            }
            if (discogs_token.is_some() || catalog == Some("lastfm"))
                && !burrata_store::storage::catalog_credentials_allowed()
            {
                return Err((None, "Catalog temporarily unavailable".into()));
            }
            let mut request = client.get(url.clone());
            if monochrome_error_label
                || rate_target == Some("lastfm")
                || url.host_str() == Some("ws.audioscrobbler.com")
            {
                request = request.header(header::ACCEPT, "application/json");
            }
            if let Some(token) = discogs_token.filter(|token| !token.trim().is_empty()) {
                request = request.header(header::AUTHORIZATION, format!("Discogs token={token}"));
            }
            // reqwest errors can include the full request URL. Last.fm credentials
            // are query parameters, so keep transport errors free of URL details.
            crate::diagnostic_metrics::record_http_send_attempt();
            let mut response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    last_error = if error.is_timeout() {
                        "Provider request timed out; try again".into()
                    } else {
                        "Provider connection failed; try again".into()
                    };
                    if retry
                        && attempt == 0
                        && (error.is_connect() || error.is_timeout() && !places)
                    {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    }
                    return Err((None, last_error));
                }
            };
            let status = response.status();
            if musicbrainz && (status.as_u16() == 429 || status.is_server_error()) {
                self.official_refusal.notify_waiters();
            }
            if catalog.is_some_and(|provider| catalog_cooldown(provider, &response))
                && burrata_store::storage::is_guest_call()
            {
                return Err((
                    Some(status.as_u16()),
                    "Catalog temporarily unavailable".into(),
                ));
            }
            if retry && matches!(status.as_u16(), 429 | 502 | 503 | 504) && attempt < 2 {
                let requested = response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(1u64 << attempt);
                waited = waited.saturating_add(requested);
                if !places || waited <= 6 {
                    last_status = Some(status.as_u16());
                    last_error = format!("Provider returned HTTP {status}");
                    tokio::time::sleep(Duration::from_secs(requested.clamp(1, 8))).await;
                    continue;
                }
            }
            if !status.is_success() {
                if catalog == Some("lastfm") {
                    let code = lastfm_read::read_error_code(&mut response).await;
                    if status == reqwest::StatusCode::FORBIDDEN
                        && code == Some(lastfm_read::PRO_REQUIRED_CODE)
                    {
                        return Err((Some(status.as_u16()), lastfm_read::PRO_REQUIRED.into()));
                    }
                    if let Some(code) = code.filter(|code| matches!(*code, 2..=18 | 26 | 29)) {
                        log::warn!(
                            "Last.fm returned HTTP {} (API code {})",
                            status.as_u16(),
                            code
                        );
                    }
                }
                let message = if musicbrainz && (status.as_u16() == 429 || status.is_server_error())
                {
                    BUSY.into()
                } else if monochrome_error_label {
                    format!("Monochrome catalog returned HTTP {status}")
                } else {
                    format!("Provider returned HTTP {status}")
                };
                return Err((Some(status.as_u16()), message));
            }
            let lastfm_json = catalog == Some("lastfm") && lastfm_read::supports_json(&response);
            const BODY_LIMIT: usize = 8 * 1024 * 1024;
            if response
                .content_length()
                .is_some_and(|length| length > BODY_LIMIT as u64)
            {
                return Err((None, "Catalog response exceeds size limit".into()));
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|error| {
                let message = if error.is_timeout() {
                    "Provider response timed out; try again".to_owned()
                } else {
                    "Provider response could not be read".to_owned()
                };
                (None, message)
            })? {
                if chunk.len() > BODY_LIMIT.saturating_sub(body.len()) {
                    return Err((None, "Catalog response exceeds size limit".into()));
                }
                body.extend_from_slice(&chunk);
            }
            let value: Value = serde_json::from_slice(&body)
                .map_err(|error| (None, format!("Provider returned invalid JSON: {error}")))?;
            if lastfm_json
                && lastfm_read::error_code(&value) == Some(lastfm_read::PRO_REQUIRED_CODE)
            {
                return Err((None, lastfm_read::PRO_REQUIRED.into()));
            }
            if value.get("error").is_some() {
                return Err((None, "Provider rejected the request or credential".into()));
            }
            return Ok(value);
        }
        Err((last_status, format!("{last_error} after retries")))
    }

    async fn lidarr_get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
        #[cfg(any(test, feature = "test-support"))]
        {
            crate::lidarr_metadata::get_at(&self.client, &self.endpoints.lidarr, path, query).await
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            crate::lidarr_metadata::get(&self.client, path, query).await
        }
    }

    async fn lidarr_release_group(&self, id: &str) -> Option<Value> {
        const CACHE: &str = "artists.release-group.lidarr.v1";
        if let Ok(Some(data)) = self.store.get_provider_cache(CACHE, id) {
            if data["id"].as_str() == Some(id) {
                return Some(data);
            }
        }
        let data = self.lidarr_get(&format!("album/{id}"), &[]).await.ok()?;
        let group = crate::lidarr_metadata::release_group(&data, id)?;
        let _ = self.store.set_provider_cache(CACHE, id, &group, LIST_TTL);
        Some(group)
    }

    async fn aggregate_discogs_search(
        &self,
        query: &str,
        kind: &str,
        page_size: u32,
        page: u32,
        cache_key: &str,
        token: Option<&str>,
    ) -> Option<Result<Value, String>> {
        let token = token.filter(|value| !value.trim().is_empty())?;
        let query = [
            ("q", query.to_owned()),
            ("type", kind.into()),
            ("per_page", page_size.to_string()),
            ("page", page.to_string()),
        ];
        let namespace = if kind == "artist" {
            "artists.search.discogs"
        } else {
            "albums.search.discogs"
        };
        Some(
            self.discogs_json(
                "database/search",
                &query,
                namespace,
                cache_key,
                SEARCH_TTL,
                token,
            )
            .await,
        )
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    #[cfg(test)]
    pub fn set_musicbrainz_endpoint_for_test(&mut self, endpoint: String) {
        self.endpoints.musicbrainz = endpoint;
    }

    fn musicbrainz_url(&self, path: &str, query: &[(&str, String)]) -> Result<Url, String> {
        let mut url = Url::parse(&format!("{}/{path}", self.endpoints.musicbrainz))
            .map_err(|error| error.to_string())?;
        url.query_pairs_mut().append_pair("fmt", "json");
        for (key, value) in query {
            url.query_pairs_mut().append_pair(key, value);
        }
        Ok(url)
    }

    async fn musicbrainz_json(
        &self,
        path: &str,
        query: &[(&str, String)],
        namespace: &str,
        cache_key: &str,
        ttl: u64,
    ) -> Result<Value, String> {
        let url = self.musicbrainz_url(path, query)?;
        self.get_json(namespace, cache_key, url, ttl, None).await
    }

    /// Look up one resource URL in MusicBrainz (`/ws/2/url?inc=artist-rels`),
    /// returning `Ok(None)` on HTTP 404 and `Err(...)` on retryable errors.
    pub async fn musicbrainz_url_artist_rels(
        &self,
        resource: &str,
    ) -> Result<Option<Value>, String> {
        let url = self.musicbrainz_url(
            "url",
            &[
                ("resource", resource.to_owned()),
                ("inc", "artist-rels".into()),
            ],
        )?;
        match self
            .send_json_with_status(Some("musicbrainz"), url, false, None)
            .await
        {
            Ok(value) => Ok(Some(value)),
            Err((Some(404), _)) => Ok(None),
            Err((_, error)) => Err(error),
        }
    }

    pub async fn musicbrainz_release_for_playback(
        &self,
        release_id: &str,
    ) -> Result<Value, String> {
        if !valid_crosswalk_mbid(release_id) {
            return Err("Invalid MusicBrainz release identity".into());
        }
        if let Some(release) = self
            .store
            .get_provider_cache("artists.release-tracks.musicbrainz", release_id)?
        {
            return Ok(release);
        }
        self.musicbrainz_json(
            &format!("release/{release_id}"),
            &[("inc", "recordings+artist-credits".into())],
            "playback.musicbrainz-release-tracks.v1",
            release_id,
            LIST_TTL,
        )
        .await
    }

    pub async fn musicbrainz_isrc_identifies_recording(
        &self,
        isrc: &str,
        recording_id: &str,
    ) -> bool {
        if crate::recording_identity::normalize_isrc(isrc).as_deref() != Some(isrc)
            || !valid_mbid(recording_id)
        {
            return false;
        }
        self.musicbrainz_json(
            &format!("isrc/{isrc}"),
            &[],
            "playback.musicbrainz-isrc.v1",
            isrc,
            LIST_TTL,
        )
        .await
        .is_ok_and(|data| {
            data["recordings"]
                .as_array()
                .is_some_and(|rows| rows.len() == 1 && rows[0]["id"].as_str() == Some(recording_id))
        })
    }

    /// Names for ID-only Discogs references that are available without any
    /// network request: embedded members/groups/aliases plus cached lookups.
    /// Returns the resolved map and the references still needing a lookup.
    fn cached_discogs_biography_entities(
        &self,
        text: &str,
        data: &Value,
    ) -> (BTreeMap<String, String>, Vec<(char, String)>) {
        fill_discogs_biography_entities(text, data, |namespace, id| {
            self.store.get_provider_cache(namespace, id).ok().flatten()
        })
    }

    /// Resolve the remaining ID-only Discogs references of an artist's
    /// biography over the network (rate limited, capped, cached) under a
    /// bounded total budget. Runs off the profile load path.
    pub async fn resolve_artist_biography_entities(
        &self,
        discogs_artist_id: &str,
        credentials: &ArtistCredentials,
    ) -> Result<BTreeMap<String, String>, String> {
        if discogs_artist_id.is_empty()
            || discogs_artist_id.len() > 20
            || !discogs_artist_id.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err("Invalid Discogs artist identity".into());
        }
        // Discogs serves these reads without a token at a lower rate limit;
        // the shared rate limiter and caches apply either way.
        let token = credentials
            .discogs_token
            .as_deref()
            .filter(|value| !value.trim().is_empty());
        let data = self
            .discogs_json_optional_token(
                &format!("artists/{discogs_artist_id}"),
                &[],
                "artists.profile.discogs",
                discogs_artist_id,
                PROFILE_TTL,
                token,
            )
            .await?;
        let text = data["profile"].as_str().unwrap_or_default();
        let (mut resolved, pending) = self.cached_discogs_biography_entities(text, &data);
        let _ = tokio::time::timeout(Duration::from_secs(8), async {
            for (kind, id) in &pending {
                let (path, namespace, field) = discogs_entity_lookup(*kind);
                match self
                    .discogs_json_optional_token(
                        &format!("{path}/{id}"),
                        &[],
                        namespace,
                        id,
                        PROFILE_TTL,
                        token,
                    )
                    .await
                {
                    Ok(value) => {
                        if let Some(name) = value[field]
                            .as_str()
                            .map(clean_discogs_display_name)
                            .filter(|name| !name.is_empty())
                        {
                            resolved.insert(format!("{kind}{id}"), name);
                        }
                    }
                    Err(error) => {
                        // Remember definitive misses briefly so a dead reference does
                        // not cost a request on every page load; keep transient errors retryable.
                        if !error.contains("timed out") && !error.contains("connection") {
                            let _ = self.store.set_provider_cache(
                                namespace,
                                id,
                                &json!({"unresolved": true}),
                                60 * 60,
                            );
                        }
                    }
                }
            }
        })
        .await;
        Ok(resolved)
    }

    async fn discogs_json(
        &self,
        path: &str,
        query: &[(&str, String)],
        namespace: &str,
        cache_key: &str,
        ttl: u64,
        token: &str,
    ) -> Result<Value, String> {
        self.discogs_json_optional_token(path, query, namespace, cache_key, ttl, Some(token))
            .await
    }

    async fn discogs_json_optional_token(
        &self,
        path: &str,
        query: &[(&str, String)],
        namespace: &str,
        cache_key: &str,
        ttl: u64,
        token: Option<&str>,
    ) -> Result<Value, String> {
        let mut url = Url::parse(&format!("{}/{path}", self.endpoints.discogs))
            .map_err(|error| error.to_string())?;
        for (key, value) in query {
            url.query_pairs_mut().append_pair(key, value);
        }
        self.get_json(namespace, cache_key, url, ttl, token).await
    }

    /// Fetch raw Discogs release JSON for one playback proof. This deliberately
    /// bypasses the normal artist/release cache and never writes the response;
    /// callers keep their own fingerprinted, short-lived evidence cache.
    pub async fn fresh_discogs_release_for_playback(
        &self,
        release_id: &str,
        token: Option<&str>,
        cancel: tokio::sync::watch::Receiver<bool>,
        deadline: tokio::time::Instant,
    ) -> Result<Value, String> {
        if release_id.is_empty()
            || release_id.len() > 20
            || !release_id.bytes().all(|byte| byte.is_ascii_digit())
            || release_id
                .parse::<u64>()
                .ok()
                .filter(|id| *id > 0)
                .is_none()
            || token.is_some_and(|token| token.trim().is_empty())
        {
            return Err("Discogs playback metadata request is invalid".into());
        }
        let mut url = Url::parse(&format!("{}/releases/{release_id}", self.endpoints.discogs))
            .map_err(|_| "Discogs playback metadata endpoint is invalid")?;
        #[cfg(test)]
        crate::test_support::assert_loopback(&url);
        url.query_pairs_mut().append_pair("curr_abbr", "USD");
        let client = &self.client;
        let token = token.map(str::to_owned);
        let work = async move {
            for attempt in 0..3 {
                if burrata_store::storage::is_guest_call()
                    && !catalog_budget("discogs").admit(std::time::Instant::now())
                {
                    return Err("Catalog temporarily unavailable".into());
                }
                discogs_rate_limit().await?;
                if token.is_some() && !burrata_store::storage::catalog_credentials_allowed() {
                    return Err("Catalog temporarily unavailable".into());
                }
                let mut request = client.get(url.clone());
                if let Some(token) = token.as_deref() {
                    request =
                        request.header(header::AUTHORIZATION, format!("Discogs token={token}"));
                }
                crate::diagnostic_metrics::record_http_send_attempt();
                let response = request
                    .send()
                    .await
                    .map_err(|_| "Discogs playback metadata request failed".to_owned())?;
                let status = response.status();
                if catalog_cooldown("discogs", &response) && burrata_store::storage::is_guest_call()
                {
                    return Err("Catalog temporarily unavailable".into());
                }
                if matches!(status.as_u16(), 429 | 502 | 503 | 504) && attempt < 2 {
                    let retry_after = response
                        .headers()
                        .get(header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(1u64 << attempt)
                        .clamp(1, 2);
                    tokio::time::sleep(Duration::from_secs(retry_after)).await;
                    continue;
                }
                if !status.is_success() {
                    return Err(format!("Discogs playback metadata returned HTTP {status}"));
                }
                const BODY_LIMIT: usize = 512 * 1024;
                if response
                    .content_length()
                    .is_some_and(|length| length > BODY_LIMIT as u64)
                {
                    return Err("Discogs playback metadata exceeds size limit".into());
                }
                let mut response = response;
                let mut bytes = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| "Discogs playback metadata response failed".to_owned())?
                {
                    if bytes.len().saturating_add(chunk.len()) > BODY_LIMIT {
                        return Err("Discogs playback metadata exceeds size limit".into());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                return serde_json::from_slice(&bytes)
                    .map_err(|_| "Discogs playback metadata JSON is invalid".into());
            }
            Err("Discogs playback metadata retries were exhausted".into())
        };
        tokio::select! {
            biased;
            _ = crate::playback_util::wait_for_cancellation(cancel.clone()) => Err("Cancelled".into()),
            result = tokio::time::timeout_at(deadline, work) => {
                result.map_err(|_| "Discogs playback metadata exceeded its deadline".to_owned())?
            }
        }
    }

    async fn monochrome_json(
        &self,
        path: &str,
        namespace: &str,
        cache_key: &str,
        ttl: u64,
    ) -> Result<Value, String> {
        if self.endpoints.monochrome == MONOCHROME {
            if let Some(value) = self.store.get_provider_cache(namespace, cache_key)? {
                return Ok(value);
            }
            let value = crate::monochrome::Client::new()?
                .catalog_detail(
                    path.trim_start_matches('/')
                        .split('/')
                        .next()
                        .unwrap_or_default(),
                    path.rsplit('/').next().unwrap_or_default(),
                )
                .await?;
            // A cache write must never discard a valid provider response.
            let _ = self
                .store
                .set_provider_cache(namespace, cache_key, &value, ttl);
            return Ok(value);
        }
        let url = Url::parse(&format!("{}{path}", self.endpoints.monochrome))
            .map_err(|error| error.to_string())?;
        self.get_json(namespace, cache_key, url, ttl, None).await
    }

    async fn monochrome_search(
        &self,
        kind: &str,
        query: &str,
        limit: u32,
        namespace: &str,
        cache_key: &str,
    ) -> Result<Value, String> {
        let cache_key_owned = cache_key.to_owned();
        if self.endpoints.monochrome == MONOCHROME {
            if let Some(value) = self.store.get_provider_cache(namespace, &cache_key_owned)? {
                return Ok(value);
            }
            let rows = crate::monochrome::Client::new()?
                .search_catalog(kind, query, limit as usize)
                .await?;
            let field = if kind == "artists" {
                "artists"
            } else {
                "releases"
            };
            let value = json!({field:rows});
            self.store
                .set_provider_cache(namespace, &cache_key_owned, &value, SEARCH_TTL)?;
            return Ok(value);
        }
        let path = match kind {
            "artists" => "/search/artists",
            "releases" => "/search/releases",
            _ => return Err("Unsupported Monochrome catalog search".into()),
        };
        let mut url = Url::parse(&format!("{}{path}", self.endpoints.monochrome))
            .map_err(|error| error.to_string())?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("limit", &limit.min(25).to_string());
        self.get_json(namespace, cache_key, url, SEARCH_TTL, None)
            .await
    }

    pub async fn search_artists(
        &self,
        query: &str,
        page: u32,
        page_size: u32,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistSearchPage, String> {
        self.search_artists_in(query, page, page_size, credentials, Mode::Complete)
            .await
    }

    /// The same search for the playing song's artist card: Lidarr's copy may
    /// answer first. Its rows carry no aliases.
    pub async fn search_artists_quick(
        &self,
        query: &str,
        page: u32,
        page_size: u32,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistSearchPage, String> {
        self.search_artists_in(query, page, page_size, credentials, Mode::Browse)
            .await
    }

    async fn search_artists_in(
        &self,
        query: &str,
        page: u32,
        page_size: u32,
        credentials: &ArtistCredentials,
        mode: Mode,
    ) -> Result<ArtistSearchPage, String> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 120 {
            return Err("Artist search must contain 1–120 characters".into());
        }
        if !(1..=200).contains(&page) || !(1..=PAGE_SIZE).contains(&page_size) {
            return Err("Artist search page or page size is out of range".into());
        }
        let cache_id = format!("{}:{page}:{page_size}", query.to_lowercase());
        let mut warnings = credentials.warnings.clone();
        let mut results = Vec::new();
        let mut total = None;
        let mut more = false;
        let mut provider_succeeded = false;
        let (musicbrainz, discogs) = tokio::join!(
            // Artist Pages also use this aggregate for exact-name and alias decisions.
            self.artist_search("musicbrainz", query, page, page_size, credentials, mode),
            self.aggregate_discogs_search(
                query,
                "artist",
                page_size,
                page,
                &cache_id,
                credentials.discogs_token.as_deref()
            ),
        );
        match musicbrainz {
            Ok(data) => {
                provider_succeeded = true;
                total = data.total;
                more = data.has_more;
                results.extend(data.results);
                for warning in data.warnings {
                    if !warnings.contains(&warning) {
                        warnings.push(warning);
                    }
                }
            }
            Err(error) => warnings.push(format!("MusicBrainz artist search failed: {error}")),
        }
        if let Some(discogs) = discogs {
            match discogs {
                Ok(data) => {
                    provider_succeeded = true;
                    if let Some(items) = data["results"].as_array() {
                        results.extend(items.iter().filter_map(parse_discogs_artist));
                    }
                    more |= data["pagination"]["pages"]
                        .as_u64()
                        .is_some_and(|n| n > page as u64);
                    total =
                        total.or_else(|| data["pagination"]["items"].as_u64().map(|n| n as u32));
                }
                Err(error) => warnings.push(format!("Discogs artist search failed: {error}")),
            }
        }
        if !provider_succeeded && warnings.iter().any(|warning| warning.contains(" failed:")) {
            return Err(warnings.join("; "));
        }
        self.attach_cached_musicbrainz_artist_images(&mut results);
        Ok(ArtistSearchPage {
            query: query.into(),
            page,
            page_size,
            total,
            has_more: more,
            results,
            warnings,
        })
    }

    pub async fn musicbrainz_suggestions(
        &self,
        query: &str,
    ) -> Result<Vec<ArtistSearchResult>, String> {
        Ok(self
            .search_artists_for("musicbrainz", query, 1, 5, &ArtistCredentials::default())
            .await?
            .results)
    }

    /// Search exactly one provider. Discovery source tabs use this API so a
    /// selected source never waits on, mixes with, or inherits errors from its
    /// sibling catalog. `search_artists` remains aggregated for Artist Pages.
    pub async fn search_artists_for(
        &self,
        provider: &str,
        query: &str,
        page: u32,
        page_size: u32,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistSearchPage, String> {
        self.artist_search(provider, query, page, page_size, credentials, Mode::Browse)
            .await
    }

    /// Name matching requires the official aliases and disambiguation.
    pub async fn search_artists_for_match(
        &self,
        provider: &str,
        query: &str,
        page: u32,
        page_size: u32,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistSearchPage, String> {
        self.artist_search(
            provider,
            query,
            page,
            page_size,
            credentials,
            Mode::Complete,
        )
        .await
    }

    async fn artist_search(
        &self,
        provider: &str,
        query: &str,
        page: u32,
        page_size: u32,
        credentials: &ArtistCredentials,
        mode: Mode,
    ) -> Result<ArtistSearchPage, String> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 120 {
            return Err("Artist search must contain 1–120 characters".into());
        }
        if !(1..=200).contains(&page) || !(1..=PAGE_SIZE).contains(&page_size) {
            return Err("Artist search page or page size is out of range".into());
        }
        if provider == youtube_music_catalog::PROVIDER {
            let (results, has_more) =
                youtube_music_catalog::search_artists(&self.store, query, page, page_size).await?;
            return Ok(ArtistSearchPage {
                query: query.into(),
                page,
                page_size,
                total: None,
                has_more,
                results,
                warnings: Vec::new(),
            });
        }
        if provider == "monochrome" && page > 1 {
            return Ok(ArtistSearchPage {
                query: query.into(),
                page,
                page_size,
                total: None,
                has_more: false,
                results: Vec::new(),
                warnings: vec![
                    "Monochrome artist search does not provide additional pages.".into(),
                ],
            });
        }
        let offset = (page - 1) * page_size;
        let cache_id = format!("{}:{page}:{page_size}", query.to_lowercase());
        let (mut results, total, has_more) = match provider {
            "musicbrainz" => {
                let data = self
                    .catalog_page(Kind::Artist, query, page, page_size, mode)
                    .await?;
                let count = data["count"]
                    .as_u64()
                    .map(|n| n.min(u32::MAX as u64) as u32);
                let rows = data["artists"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(page_size as usize)
                    .filter_map(parse_musicbrainz_artist)
                    .collect::<Vec<ArtistSearchResult>>();
                let more = data["more"] == true || count.is_some_and(|n| offset + page_size < n);
                (rows, count, more)
            }
            "discogs" => {
                let token = credentials
                    .discogs_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Discogs is not configured")?;
                let params = vec![
                    ("q", query.to_owned()),
                    ("type", "artist".into()),
                    ("per_page", page_size.to_string()),
                    ("page", page.to_string()),
                ];
                let data = self
                    .discogs_json(
                        "database/search",
                        &params,
                        "artists.search.discogs",
                        &cache_id,
                        SEARCH_TTL,
                        token,
                    )
                    .await?;
                let rows = data["results"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(parse_discogs_artist)
                    .collect::<Vec<ArtistSearchResult>>();
                let count = data["pagination"]["items"]
                    .as_u64()
                    .map(|n| n.min(u32::MAX as u64) as u32);
                let more = data["pagination"]["pages"]
                    .as_u64()
                    .is_some_and(|n| n > page as u64);
                (rows, count, more)
            }
            "monochrome" => {
                let data = self
                    .monochrome_search(
                        "artists",
                        query,
                        page_size,
                        "artists.search.monochrome.v1",
                        &format!("{}:{page_size}", query.to_lowercase()),
                    )
                    .await?;
                let rows = data["artists"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(parse_monochrome_artist)
                    .collect();
                (rows, None, false)
            }
            _ => return Err("Unsupported artist search provider".into()),
        };
        if provider == "musicbrainz" {
            self.attach_cached_musicbrainz_artist_images(&mut results);
        }
        let mut search_warnings = credentials.warnings.clone();
        if provider == "monochrome" && results.len() >= page_size as usize {
            search_warnings.push(
                "Showing a limited set of matches. Refine your search to narrow the results."
                    .into(),
            );
        }
        Ok(ArtistSearchPage {
            query: query.into(),
            page,
            page_size,
            total,
            has_more,
            results,
            warnings: search_warnings,
        })
    }

    pub async fn search_albums(
        &self,
        query: &str,
        page: u32,
        credentials: &ArtistCredentials,
    ) -> Result<AlbumSearchPage, String> {
        self.search_albums_aggregate(query, page, credentials, false)
            .await
    }

    /// One-page candidate discovery. Lidarr may omit results without a total;
    /// callers must treat a returned continuation as incomplete discovery.
    pub async fn search_album_candidates(
        &self,
        query: &str,
        credentials: &ArtistCredentials,
    ) -> Result<AlbumSearchPage, String> {
        self.search_albums_aggregate(query, 1, credentials, true)
            .await
    }

    async fn search_albums_aggregate(
        &self,
        query: &str,
        page: u32,
        credentials: &ArtistCredentials,
        candidate_mode: bool,
    ) -> Result<AlbumSearchPage, String> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 120 {
            return Err("Album search must contain 1–120 characters".into());
        }
        if !(1..=200).contains(&page) {
            return Err("Album search page is out of range".into());
        }
        let cache_key = format!("v2:{}:{page}", query.to_lowercase());
        let mut items = Vec::new();
        let mut has_more = false;
        let mut warnings = credentials.warnings.clone();
        // Paginated callers need authoritative MusicBrainz totals. A one-page
        // candidate lookup can use Lidarr but must retain its incompleteness.
        let (musicbrainz, discogs) = tokio::join!(
            self.search_albums_for_impl(
                "musicbrainz",
                query,
                page,
                credentials,
                PAGE_SIZE,
                if candidate_mode {
                    Mode::Candidates
                } else {
                    Mode::Complete
                }
            ),
            self.aggregate_discogs_search(
                query,
                "release",
                PAGE_SIZE,
                page,
                &cache_key,
                credentials.discogs_token.as_deref()
            ),
        );
        match musicbrainz {
            Ok(data) => {
                has_more |= data.next_page.is_some();
                items.extend(data.items);
            }
            Err(error) => warnings.push(format!("MusicBrainz album search failed: {error}")),
        }
        if let Some(discogs) = discogs {
            match discogs {
                Ok(data) => {
                    if let Some(results) = data["results"].as_array() {
                        items.extend(results.iter().filter_map(parse_discogs_release));
                    }
                    has_more |= data["pagination"]["pages"]
                        .as_u64()
                        .is_some_and(|pages| pages > page as u64);
                }
                Err(error) => warnings.push(format!("Discogs album search failed: {error}")),
            }
        } else {
            warnings.push(
                "Discogs album search is not configured; connect a token to include its catalog."
                    .into(),
            );
        }
        if items.is_empty()
            && !warnings.is_empty()
            && warnings.iter().all(|warning| warning.contains("failed:"))
        {
            return Err(warnings.join("; "));
        }
        let mut unique = Vec::new();
        for item in items {
            if !unique.iter().any(|existing: &ArtistReleaseRef| {
                existing.release.provider == item.release.provider
                    && existing.source_url == item.source_url
            }) {
                unique.push(item);
            }
        }
        Ok(AlbumSearchPage {
            items: unique,
            next_page: has_more.then_some(page + 1),
            warnings,
        })
    }

    /// Find exact editions under the artist name printed on the release.
    pub async fn find_musicbrainz_credited_editions(
        &self,
        title: &str,
        credited_artist: &str,
    ) -> Option<Vec<(ArtistReleaseRef, ArtistRef, String)>> {
        if title.is_empty()
            || title.chars().count() > 120
            || credited_artist.trim().is_empty()
            || credited_artist.chars().count() > 120
        {
            return None;
        }
        let query = format!(
            "release:\"{}\" AND creditname:\"{}\"",
            lucene_escape(title),
            lucene_escape(credited_artist)
        );
        let result = self
            .musicbrainz_json(
                "release",
                &[("query", query.clone()), ("limit", "12".into())],
                "navigation.credited-edition.musicbrainz.v2",
                &query,
                SEARCH_TTL,
            )
            .await
            .ok()?;
        let rows = result["releases"].as_array()?;
        // A famous album has dozens of editions; the first page is enough because
        // every row is still checked against its exact title and credit.
        if result["count"]
            .as_u64()
            .is_none_or(|count| count < rows.len() as u64)
            || result["offset"].as_u64() != Some(0)
            || rows.len() > 12
        {
            return None;
        }
        let fold = crate::recording_identity::search_fold;
        let wanted_title = fold(title);
        let wanted_artist = fold(credited_artist);
        let mut editions = rows
            .iter()
            .filter_map(|row| {
                if fold(row["title"].as_str()?) != wanted_title {
                    return None;
                }
                let id = row["id"].as_str().filter(|id| valid_mbid(id))?;
                let [credit] = row["artist-credit"].as_array()?.as_slice() else {
                    return None;
                };
                if fold(credit["name"].as_str()?) != wanted_artist {
                    return None;
                }
                let artist = ArtistRef {
                    provider: "musicbrainz".into(),
                    id: credit["artist"]["id"]
                        .as_str()
                        .filter(|id| valid_mbid(id))?
                        .to_owned(),
                };
                let group = row["release-group"]["id"]
                    .as_str()
                    .filter(|id| valid_mbid(id))
                    .unwrap_or(id);
                Some((
                    row["status"] != "Official",
                    parse_musicbrainz_release(row, &artist)?,
                    artist,
                    group.to_owned(),
                ))
            })
            .collect::<Vec<_>>();
        editions.sort_by(|a, b| {
            (
                a.0,
                a.1.release_date
                    .as_deref()
                    .filter(|date| !date.is_empty())
                    .unwrap_or("9999"),
                &a.1.release.id,
            )
                .cmp(&(
                    b.0,
                    b.1.release_date
                        .as_deref()
                        .filter(|date| !date.is_empty())
                        .unwrap_or("9999"),
                    &b.1.release.id,
                ))
        });
        Some(
            editions
                .into_iter()
                .map(|(_, release, artist, group)| (release, artist, group))
                .collect(),
        )
    }

    /// Provider-scoped release search used by unified discovery sources.
    /// The combined `search_albums` API remains unchanged for Artist Pages.
    pub async fn search_albums_for(
        &self,
        provider: &str,
        query: &str,
        page: u32,
        credentials: &ArtistCredentials,
    ) -> Result<AlbumSearchPage, String> {
        self.search_albums_for_impl(provider, query, page, credentials, PAGE_SIZE, Mode::Browse)
            .await
    }

    pub(crate) async fn discovery_albums(
        &self,
        query: &str,
        page: u32,
        size: u32,
    ) -> Result<AlbumSearchPage, String> {
        self.search_albums_for_impl(
            "musicbrainz",
            query,
            page,
            &ArtistCredentials::default(),
            size.clamp(1, PAGE_SIZE),
            Mode::Browse,
        )
        .await
    }

    async fn search_albums_for_impl(
        &self,
        provider: &str,
        query: &str,
        page: u32,
        credentials: &ArtistCredentials,
        size: u32,
        mode: Mode,
    ) -> Result<AlbumSearchPage, String> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 120 {
            return Err("Album search must contain 1–120 characters".into());
        }
        if !(1..=200).contains(&page) {
            return Err("Album search page is out of range".into());
        }
        if provider == youtube_music_catalog::PROVIDER {
            let (items, has_more) =
                youtube_music_catalog::search_albums(&self.store, query, page, PAGE_SIZE).await?;
            return Ok(AlbumSearchPage {
                items,
                next_page: (has_more && page < 200).then_some(page + 1),
                warnings: Vec::new(),
            });
        }
        if provider == "monochrome" && page > 1 {
            return Ok(AlbumSearchPage {
                items: Vec::new(),
                next_page: None,
                warnings: vec![
                    "Monochrome release search does not provide additional pages.".into(),
                ],
            });
        }
        let offset = (page - 1) * size;
        let cache_key = format!("v2:{}:{page}", query.to_lowercase());
        let (items, has_more) = match provider {
            "musicbrainz" => {
                let data = self
                    .catalog_page(Kind::Album, query, page, size, mode)
                    .await?;
                let count = data["count"].as_u64().unwrap_or(0) as u32;
                let items = data["release-groups"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(size as usize)
                    .filter_map(parse_musicbrainz_release_group)
                    .collect::<Vec<ArtistReleaseRef>>();
                (
                    items,
                    (mode == Mode::Candidates && data["lidarr"] == true)
                        || data["more"] == true
                        || offset.saturating_add(size) < count,
                )
            }
            "discogs" => {
                let token = credentials
                    .discogs_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Discogs is not configured")?;
                let params = vec![
                    ("q", query.to_owned()),
                    ("type", "release".into()),
                    ("per_page", PAGE_SIZE.to_string()),
                    ("page", page.to_string()),
                ];
                let data = self
                    .discogs_json(
                        "database/search",
                        &params,
                        "albums.search.discogs",
                        &cache_key,
                        SEARCH_TTL,
                        token,
                    )
                    .await?;
                let items = data["results"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(parse_discogs_release)
                    .collect();
                let more = data["pagination"]["pages"]
                    .as_u64()
                    .is_some_and(|n| n > page as u64);
                (items, more)
            }
            "monochrome" => {
                let data = self
                    .monochrome_search(
                        "releases",
                        query,
                        PAGE_SIZE,
                        "albums.search.monochrome.v1",
                        &query.to_lowercase(),
                    )
                    .await?;
                let items = data["releases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(parse_monochrome_release)
                    .collect();
                (items, false)
            }
            _ => return Err("Unsupported album search provider".into()),
        };
        let mut warnings = credentials.warnings.clone();
        if provider == "monochrome" && items.len() >= 25 {
            warnings.push(
                "Showing up to 25 releases. This artist may have more releases on Monochrome."
                    .into(),
            );
        }
        Ok(AlbumSearchPage {
            items,
            next_page: has_more.then_some(page + 1),
            warnings,
        })
    }

    async fn wikipedia_biography(&self, qid: &str) -> Option<(String, String)> {
        let entity_url = Url::parse(&format!(
            "https://www.wikidata.org/wiki/Special:EntityData/{qid}.json"
        ))
        .ok()?;
        let entity = self
            .get_json(
                "artists.biography.wikidata.v1",
                qid,
                entity_url,
                PROFILE_TTL,
                None,
            )
            .await
            .ok()?;
        let title = wikipedia_sitelink(qid, &entity)?;
        let url = wikipedia_summary_url(&title)?;
        let summary = self
            .get_json(
                "artists.biography.wikipedia.v1",
                qid,
                url,
                PROFILE_TTL,
                None,
            )
            .await
            .ok()?;
        wikipedia_summary(qid, &summary)
    }

    async fn wikidata_portrait(&self, qid: &str) -> Option<(String, String)> {
        let namespace = "artists.portrait.wikidata.v1";
        if let Ok(Some(cached)) = self.store.get_provider_cache(namespace, qid) {
            return Some((
                cached["imageUrl"].as_str()?.to_owned(),
                cached["sourceUrl"].as_str()?.to_owned(),
            ));
        }
        // This ID comes only from the exact MusicBrainz identity's explicit URL
        // relation. Never find a portrait by guessing an artist's name.
        let mut response = self
            .client
            .get(format!(
                "https://www.wikidata.org/wiki/Special:EntityData/{qid}.json?flavor=simple"
            ))
            .send()
            .await
            .ok()?;
        if !response.status().is_success()
            || response.content_length().is_some_and(|n| n > 1024 * 1024)
        {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len().saturating_add(chunk.len()) > 1024 * 1024 {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        let raw: Value = serde_json::from_slice(&bytes).ok()?;
        let image = wikidata_portrait_urls(qid, &raw);
        let payload = image
            .as_ref()
            .map(|(image, source)| json!({"imageUrl":image,"sourceUrl":source}))
            .unwrap_or(json!({"imageUrl":null,"sourceUrl":null}));
        let _ = self
            .store
            .set_provider_cache(namespace, qid, &payload, PROFILE_TTL);
        image
    }

    fn attach_cached_musicbrainz_artist_images(&self, results: &mut [ArtistSearchResult]) {
        for result in results
            .iter_mut()
            .filter(|result| result.artist.provider == "musicbrainz")
        {
            result.image_url = self.cached_musicbrainz_artist_image(&result.artist.id);
        }
    }

    /// Reuse portrait enrichment already loaded by an artist profile without
    /// making one or more extra HTTP requests per search result.
    pub fn cached_musicbrainz_artist_image(&self, artist_id: &str) -> Option<String> {
        if !valid_mbid(artist_id) {
            return None;
        }
        if let Ok(Some(cached)) = self
            .store
            .get_provider_cache("artists.portrait.artist.v1", artist_id)
        {
            if let Some(image) = cached["imageUrl"].as_str().and_then(secure_url) {
                return Some(image);
            }
        }
        let profile = self
            .store
            .get_provider_cache("artists.profile.musicbrainz", artist_id)
            .ok()??;
        let qid = profile["relations"]
            .as_array()?
            .iter()
            .find_map(|relation| wikidata_item_id(relation["url"]["resource"].as_str()?))?;
        let portrait = self
            .store
            .get_provider_cache("artists.portrait.wikidata.v1", &qid)
            .ok()??;
        portrait["imageUrl"].as_str().and_then(secure_url)
    }

    /// Search thumbnails must not wait for biography, top tracks or discography.
    /// Resolve only artwork attached to the exact provider identity.
    pub async fn get_artist_artwork(
        &self,
        artist: &ArtistRef,
        credentials: &ArtistCredentials,
    ) -> Result<Option<String>, String> {
        validate_artist_ref(artist)?;
        if artist.provider == youtube_music_catalog::PROVIDER {
            return Ok(youtube_music_catalog::artist_profile(&self.store, artist)
                .await?
                .image_url);
        }
        if artist.provider == "musicbrainz" {
            if let Some(image) = self.cached_musicbrainz_artist_image(&artist.id) {
                return Ok(Some(image));
            }
        }
        let mut wikidata = None;
        let discogs = if artist.provider == "musicbrainz" {
            let data = self
                .musicbrainz_json(
                    &format!("artist/{}", artist.id),
                    &[("inc", "aliases+genres+tags+artist-rels+url-rels".into())],
                    "artists.profile.musicbrainz",
                    &artist.id,
                    PROFILE_TTL,
                )
                .await?;
            let links = data["relations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["url"]["resource"].as_str())
                .collect::<Vec<_>>();
            wikidata = links.iter().find_map(|url| wikidata_item_id(url));
            links.iter().find_map(|url| discogs_artist_id(url))
        } else {
            Some(artist.id.clone())
        };
        let mut image = None;
        if let Some(id) = discogs {
            let cached = self
                .store
                .get_provider_cache("artists.profile.discogs", &id)
                .ok()
                .flatten();
            let data = if cached.is_some() {
                cached
            } else if let Some(token) = credentials
                .discogs_token
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                tokio::time::timeout(
                    Duration::from_secs(3),
                    self.discogs_json(
                        &format!("artists/{id}"),
                        &[],
                        "artists.profile.discogs",
                        &id,
                        PROFILE_TTL,
                        token,
                    ),
                )
                .await
                .ok()
                .and_then(Result::ok)
            } else {
                None
            };
            image = data.and_then(|data| {
                data["images"].as_array().and_then(|items| {
                    items
                        .iter()
                        .find_map(|item| item["uri"].as_str().and_then(secure_url))
                })
            });
        }
        if image.is_none() {
            if let Some(qid) = wikidata {
                image = tokio::time::timeout(Duration::from_secs(3), self.wikidata_portrait(&qid))
                    .await
                    .ok()
                    .flatten()
                    .map(|(image, _)| image);
            }
        }
        if image.is_none() && artist.provider == "musicbrainz" {
            let cached = self
                .store
                .get_provider_cache("artists.profile.lastfm", &artist.id)
                .ok()
                .flatten();
            let data = if cached.is_some() {
                cached
            } else if let Some(key) = credentials
                .lastfm_api_key
                .as_deref()
                .filter(|key| !key.trim().is_empty())
            {
                tokio::time::timeout(
                    Duration::from_secs(3),
                    self.lastfm_artist_info(artist, "", key),
                )
                .await
                .ok()
                .and_then(Result::ok)
            } else {
                None
            };
            image = data.and_then(|data| {
                data["artist"]["image"].as_array().and_then(|items| {
                    items
                        .iter()
                        .rev()
                        .find_map(|item| item["#text"].as_str().and_then(secure_url))
                })
            });
        }
        if artist.provider == "musicbrainz" {
            if let Some(image) = image.as_ref() {
                let _ = self.store.set_provider_cache(
                    "artists.portrait.artist.v1",
                    &artist.id,
                    &json!({"imageUrl":image}),
                    PROFILE_TTL,
                );
            }
        }
        Ok(image)
    }

    /// Artist image with the fallback chain of [`crate::artist_artwork_chain`]:
    /// own provider, the origin context's artist, verified links, exact-name
    /// catalog matches, then the official homepage's `og:image`. A provider
    /// failure moves on to the next step. Positive results are cached for a day,
    /// clean "no image" results for a few hours; a run that skipped failing
    /// steps is not cached as a negative.
    ///
    /// `image_for` fetches one catalog artist's image (the host supplies Spotify).
    pub async fn get_artist_artwork_chained(
        &self,
        artist: &ArtistRef,
        origin: Option<&ArtistRef>,
        name_hint: Option<&str>,
        credentials: &ArtistCredentials,
        image_for: &(dyn Fn(
            ArtistRef,
        )
            -> futures_util::future::BoxFuture<'static, Result<Option<String>, String>>
              + Send
              + Sync),
    ) -> Result<Option<String>, String> {
        validate_artist_ref(artist)?;
        if let Some(origin) = origin {
            validate_artist_ref(origin)?;
        }
        let key = format!(
            "{}:{}|{}",
            artist.provider,
            artist.id,
            origin.map_or(String::new(), |o| format!("{}:{}", o.provider, o.id))
        );
        if let Some(cached) = self
            .store
            .get_provider_cache(ARTWORK_CHAIN_CACHE, &key)
            .ok()
            .flatten()
        {
            return Ok(cached["imageUrl"].as_str().and_then(secure_url));
        }
        let steps = ServiceArtworkSteps {
            service: self,
            credentials,
            image_for,
        };
        let result = crate::artist_artwork_chain::resolve(&steps, artist, origin, name_hint).await;
        let image = result.image.as_deref().and_then(secure_url);
        if image.is_some() || result.skipped.is_empty() {
            let ttl = if image.is_some() {
                PROFILE_TTL
            } else {
                ARTWORK_NEGATIVE_TTL
            };
            let _ = self.store.set_provider_cache(
                ARTWORK_CHAIN_CACHE,
                &key,
                &json!({"imageUrl": image, "source": result.source}),
                ttl,
            );
        }
        Ok(image)
    }

    /// Public Deezer artist search (name, picture); placeholder pictures are dropped.
    pub async fn deezer_artist_search(
        &self,
        name: &str,
    ) -> Result<Vec<crate::artist_artwork_chain::NamedArtist>, String> {
        let mut url =
            Url::parse("https://api.deezer.com/search/artist").map_err(|e| e.to_string())?;
        url.query_pairs_mut()
            .append_pair("q", name.trim())
            .append_pair("limit", "10");
        let data = self
            .get_json(
                "artists.search.deezer.v1",
                &name.trim().to_lowercase(),
                url,
                LIST_TTL,
                None,
            )
            .await?;
        Ok(data["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let id = row["id"].as_u64()?.to_string();
                let name = row["name"].as_str()?.to_owned();
                let image_url = ["picture_xl", "picture_big", "picture_medium"]
                    .iter()
                    .find_map(|key| row[*key].as_str())
                    .filter(|url| !url.contains("/artist//"))
                    .and_then(secure_url);
                Some(crate::artist_artwork_chain::NamedArtist {
                    artist: ArtistRef {
                        provider: "deezer".into(),
                        id,
                    },
                    name,
                    image_url,
                })
            })
            .collect())
    }

    /// Public Deezer artist search as navigation rows (no sign-in).
    pub async fn deezer_artist_navigation_search(
        &self,
        name: &str,
    ) -> Result<Vec<ArtistSearchResult>, String> {
        Ok(self
            .deezer_artist_search(name)
            .await?
            .into_iter()
            .map(|row| {
                let url = format!("https://www.deezer.com/artist/{}", row.artist.id);
                ArtistSearchResult {
                    artist: row.artist,
                    name: row.name,
                    source_url: url,
                    image_url: row.image_url,
                    artist_type: None,
                    sort_name: None,
                    name_aliases: Vec::new(),
                    disambiguation: None,
                    country: None,
                    begin_date: None,
                    end_date: None,
                    score: None,
                }
            })
            .collect())
    }

    /// Public Deezer album list of one artist (titles, years, single flag), no sign-in.
    pub async fn deezer_artist_release_evidence(
        &self,
        id: &str,
    ) -> Result<Vec<crate::catalog_artist_corroboration::ReleaseEvidence>, String> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Invalid Deezer artist id".into());
        }
        let mut url = Url::parse(&format!("https://api.deezer.com/artist/{id}/albums"))
            .map_err(|e| e.to_string())?;
        url.query_pairs_mut().append_pair("limit", "100");
        let data = self
            .get_json("artists.releases.deezer.v1", id, url, LIST_TTL, None)
            .await?;
        Ok(parse_deezer_release_evidence(&data))
    }

    async fn musicbrainz_artist_relations(&self, id: &str) -> Result<Value, String> {
        self.musicbrainz_json(
            &format!("artist/{id}"),
            &[("inc", "aliases+genres+tags+artist-rels+url-rels".into())],
            "artists.profile.musicbrainz",
            id,
            PROFILE_TTL,
        )
        .await
    }

    pub async fn get_artist_profile(
        &self,
        artist: &ArtistRef,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistProfile, String> {
        self.get_artist_profile_with_mapping(artist, credentials, true, false)
            .await
    }

    pub async fn get_artist_profile_read_only(
        &self,
        artist: &ArtistRef,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistProfile, String> {
        self.get_artist_profile_with_mapping(artist, credentials, false, false)
            .await
    }

    /// The artist page: Lidarr's copy may answer first.
    pub async fn browse_artist_profile(
        &self,
        artist: &ArtistRef,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistProfile, String> {
        self.get_artist_profile_with_mapping(artist, credentials, true, true)
            .await
    }

    async fn get_artist_profile_with_mapping(
        &self,
        artist: &ArtistRef,
        credentials: &ArtistCredentials,
        store_mapping: bool,
        browse: bool,
    ) -> Result<ArtistProfile, String> {
        validate_artist_ref(artist)?;
        let write_mapping = store_mapping && !crate::storage::is_listening_guest_call();
        if artist.provider == crate::bandcamp_artist_catalog::PROVIDER {
            return crate::bandcamp_artist_catalog::profile(&self.store, artist).await;
        }
        if artist.provider == youtube_music_catalog::PROVIDER {
            return youtube_music_catalog::artist_profile(&self.store, artist).await;
        }
        let mut warnings = credentials.warnings.clone();
        let mut genres;
        let mut tags;
        let mut aliases;
        let mut links = Vec::new();
        let mut top_tracks = Vec::new();
        let mut biography = None;
        let mut biography_source = None;
        let mut discogs_profile_data: Option<Value> = None;
        let mut image_url = None;
        let mut biography_options: Vec<ArtistBiographyOption> = Vec::new();
        let mut image_options: Vec<ArtistImageOption> = Vec::new();
        let mut lastfm_available = false;
        let mut lastfm_pro_required = false;
        // A MusicBrainz page prefers Wikipedia text over the terser linked Discogs profile.
        let mut discogs_supplement_biography: Option<String> = None;
        let mut discogs_crosslink = (artist.provider == "discogs").then(|| artist.id.clone());
        let (mut begin_area, mut associated_area) = (None, None);
        let mut base_artist = match artist.provider.as_str() {
            "monochrome" => {
                let data = self
                    .monochrome_json(
                        &format!("/artists/{}", artist.id),
                        "artists.profile.monochrome.v1",
                        &artist.id,
                        PROFILE_TTL,
                    )
                    .await?;
                let payload = data
                    .get("artist")
                    .filter(|value| value.is_object())
                    .unwrap_or(&data);
                let profile = parse_monochrome_artist(payload)
                    .ok_or("Monochrome artist response omitted its identity")?;
                aliases = Vec::new();
                genres = payload
                    .get("genres")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                tags = Vec::new();
                biography = payload
                    .get("bio")
                    .or_else(|| payload.get("biography"))
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .map(str::to_owned);
                biography_source = biography.as_ref().map(|_| "Monochrome".into());
                image_url = profile.image_url.clone();
                push_biography_option(
                    &mut biography_options,
                    "monochrome",
                    biography.clone(),
                    None,
                );
                push_image_option(&mut image_options, "monochrome", image_url.clone());
                links.push(ArtistExternalLink {
                    label: "Monochrome catalog".into(),
                    url: profile.source_url.clone(),
                    provider: Some("monochrome".into()),
                });
                profile
            }
            "musicbrainz" => {
                let (data, copied) = if browse {
                    self.browse_artist_data(&artist.id).await?
                } else {
                    (self.musicbrainz_artist_relations(&artist.id).await?, false)
                };
                // The partial copy is not proof of any cross-link.
                let write_mapping = write_mapping && !copied;
                if write_mapping && data["id"].as_str() == Some(artist.id.as_str()) {
                    self.record_library_url_links("artist", "musicbrainz", &artist.id, &data);
                }
                let profile = parse_musicbrainz_artist(&data)
                    .ok_or("MusicBrainz artist response omitted its identity")?;
                if valid_mbid(&artist.id) && profile.artist.id.eq_ignore_ascii_case(&artist.id) {
                    begin_area = places::parse_area(&data["begin-area"]);
                    associated_area = places::parse_area(&data["area"]);
                }
                for relation in data["relations"].as_array().into_iter().flatten() {
                    if let Some(resource) = relation["url"]["resource"].as_str() {
                        if let Some(url) = secure_url(resource) {
                            let label = relation["type"].as_str().unwrap_or("External link");
                            let provider = link_provider(&url);
                            links.push(ArtistExternalLink {
                                label: label.into(),
                                url: url.clone(),
                                provider,
                            });
                            if let Some(discogs_id) = discogs_artist_id(&url) {
                                discogs_crosslink = Some(discogs_id.clone());
                                if write_mapping {
                                    // A MusicBrainz URL relation is an explicit cross-link, never a name match.
                                    let _ = self.store.save_artist_mapping(
                                        "discogs",
                                        &discogs_id,
                                        &format!("musicbrainz:{}", artist.id),
                                    );
                                    let _ = self.store.save_artist_mapping(
                                        "musicbrainz",
                                        &artist.id,
                                        &format!("discogs:{discogs_id}"),
                                    );
                                }
                            }
                        }
                    }
                }
                aliases = data["aliases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|alias| alias["name"].as_str().map(str::to_owned))
                    .collect();
                genres = named_items(&data["genres"]);
                tags = named_items(&data["tags"]);
                profile
            }
            "discogs" => {
                let token = credentials
                    .discogs_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Connect a Discogs token to view this artist")?;
                let data = self
                    .discogs_json(
                        &format!("artists/{}", artist.id),
                        &[],
                        "artists.profile.discogs",
                        &artist.id,
                        PROFILE_TTL,
                        token,
                    )
                    .await?;
                if write_mapping
                    && data["id"].as_u64().map(|id| id.to_string()).as_deref()
                        == Some(artist.id.as_str())
                {
                    self.record_library_url_links("artist", "discogs", &artist.id, &data);
                }
                let profile = parse_discogs_artist(&data)
                    .ok_or("Discogs artist response omitted its identity")?;
                aliases = string_array(&data["aliases"]);
                genres = string_array(&data["genres"]);
                tags = string_array(&data["groups"]);
                biography = data["profile"]
                    .as_str()
                    .map(str::to_owned)
                    .filter(|s| !s.trim().is_empty());
                biography_source = biography.as_ref().map(|_| "Discogs".to_owned());
                if biography.is_some() {
                    discogs_profile_data = Some(data.clone());
                }
                image_url = data["images"].as_array().and_then(|items| {
                    items
                        .iter()
                        .find_map(|item| item["uri"].as_str().and_then(secure_url))
                });
                push_biography_option(&mut biography_options, "discogs", biography.clone(), None);
                push_image_option(&mut image_options, "discogs", image_url.clone());
                for url in string_array(&data["urls"]) {
                    if let Some(url) = secure_url(&url) {
                        let provider = link_provider(&url);
                        if let Some(mbid) = musicbrainz_artist_id(&url).filter(|_| write_mapping) {
                            let _ = self.store.save_artist_mapping(
                                "musicbrainz",
                                &mbid,
                                &format!("discogs:{}", artist.id),
                            );
                        }
                        links.push(ArtistExternalLink {
                            label: provider.clone().unwrap_or_else(|| "Artist link".into()),
                            url,
                            provider,
                        });
                    }
                }
                profile
            }
            _ => return Err("Unsupported artist identity provider".into()),
        };
        let mut source_tags = Vec::new();
        source_tags.extend(genres.iter().cloned().map(|name| ArtistTag {
            name,
            provider: artist.provider.clone(),
            kind: "genre".into(),
        }));
        source_tags.extend(tags.iter().cloned().map(|name| ArtistTag {
            name,
            provider: artist.provider.clone(),
            kind: "tag".into(),
        }));
        let discogs_configured = credentials
            .discogs_token
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty());
        let mut discogs_available = artist.provider == "discogs";
        if artist.provider == "musicbrainz" {
            if let Some(discogs_id) = discogs_crosslink.as_deref() {
                if let Some(token) = credentials
                    .discogs_token
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                {
                    match self
                        .discogs_json(
                            &format!("artists/{discogs_id}"),
                            &[],
                            "artists.profile.discogs",
                            discogs_id,
                            PROFILE_TTL,
                            token,
                        )
                        .await
                    {
                        Ok(data) => {
                            discogs_available = true;
                            discogs_supplement_biography = data["profile"]
                                .as_str()
                                .map(str::to_owned)
                                .filter(|value| !value.trim().is_empty());
                            if discogs_supplement_biography.is_some() {
                                discogs_profile_data = Some(data.clone());
                            }
                            push_biography_option(
                                &mut biography_options,
                                "discogs",
                                discogs_supplement_biography.clone(),
                                None,
                            );
                            let discogs_image = data["images"].as_array().and_then(|items| {
                                items
                                    .iter()
                                    .find_map(|item| item["uri"].as_str().and_then(secure_url))
                            });
                            push_image_option(&mut image_options, "discogs", discogs_image.clone());
                            if image_url.is_none() {
                                image_url = discogs_image;
                            }
                            extend_unique(&mut aliases, string_array(&data["aliases"]));
                            let discogs_genres = string_array(&data["genres"]);
                            let discogs_tags = string_array(&data["groups"]);
                            source_tags.extend(discogs_genres.iter().cloned().map(|name| {
                                ArtistTag {
                                    name,
                                    provider: "discogs".into(),
                                    kind: "genre".into(),
                                }
                            }));
                            source_tags.extend(discogs_tags.iter().cloned().map(|name| {
                                ArtistTag {
                                    name,
                                    provider: "discogs".into(),
                                    kind: "tag".into(),
                                }
                            }));
                            extend_unique(&mut genres, discogs_genres);
                            extend_unique(&mut tags, discogs_tags);
                            for raw_url in string_array(&data["urls"]) {
                                if let Some(url) = secure_url(&raw_url) {
                                    if !links.iter().any(|link| link.url == url) {
                                        links.push(ArtistExternalLink {
                                            label: link_provider(&url)
                                                .unwrap_or_else(|| "Discogs link".into()),
                                            provider: link_provider(&url),
                                            url,
                                        });
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            warnings.push(format!("Discogs details unavailable: {error}"))
                        }
                    }
                }
            }
        }
        // Only follow an explicit identity relation, never a name-based Wikipedia search.
        // Read-only (navigation) profiles need identity evidence, not decoration: skip the
        // sequential Wikipedia and Wikimedia fetches that pushed anchors past the timeout.
        if store_mapping && biography.is_none() && artist.provider == "musicbrainz" {
            if let Some(qid) = links.iter().find_map(|link| wikidata_item_id(&link.url)) {
                if let Ok(Some((text, source))) =
                    tokio::time::timeout(Duration::from_secs(3), self.wikipedia_biography(&qid))
                        .await
                {
                    push_biography_option(
                        &mut biography_options,
                        "wikipedia",
                        Some(text.clone()),
                        Some(source.clone()),
                    );
                    biography = Some(text);
                    biography_source = Some("Wikipedia".into());
                    links.push(ArtistExternalLink {
                        label: "Wikipedia biography".into(),
                        url: source,
                        provider: Some("wikipedia".into()),
                    });
                }
            }
        }
        fill_biography(
            &mut biography,
            &mut biography_source,
            discogs_supplement_biography.take(),
            "Discogs",
        );
        if artist.provider != "monochrome" {
            if let Some(token) = credentials
                .lastfm_api_key
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                let lastfm_result = self
                    .lastfm_artist_info(artist, &base_artist.name, token)
                    .await;
                match lastfm_result {
                    Ok(data) => {
                        lastfm_available = true;
                        let lastfm_bio = data["bio"]["content"]
                            .as_str()
                            .map(strip_html)
                            .filter(|value| !value.is_empty());
                        let lastfm_photo = lastfm_image(&data["image"]);
                        push_biography_option(
                            &mut biography_options,
                            "lastfm",
                            lastfm_bio.clone(),
                            None,
                        );
                        push_image_option(&mut image_options, "lastfm", lastfm_photo.clone());
                        if biography.is_none() {
                            biography = lastfm_bio;
                            biography_source = biography.as_ref().map(|_| "Last.fm".to_owned());
                        }
                        if image_url.is_none() {
                            image_url = lastfm_photo;
                        }
                        let lastfm_tags = named_items(&data["tags"]["tag"]);
                        source_tags.extend(lastfm_tags.iter().cloned().map(|name| ArtistTag {
                            name,
                            provider: "lastfm".into(),
                            kind: "tag".into(),
                        }));
                        for tag in lastfm_tags {
                            if !tags.contains(&tag) {
                                tags.push(tag);
                            }
                        }
                        match self
                            .lastfm_top_tracks(artist, &base_artist.name, token)
                            .await
                        {
                            Ok(tracks) => {
                                top_tracks = parse_lastfm_tracks(&tracks, &base_artist.name, artist)
                            }
                            Err(error) => {
                                lastfm_pro_required = error == lastfm_read::PRO_REQUIRED;
                                log::warn!("Last.fm top tracks unavailable: {error}");
                            }
                        }
                    }
                    Err(error) => {
                        lastfm_pro_required = error == lastfm_read::PRO_REQUIRED;
                        log::warn!("Last.fm artist details unavailable: {error}");
                    }
                }
            }
        }
        if browse && biography.is_none() && artist.provider == "musicbrainz" {
            if let Some(text) = self.copy_overview(&artist.id).await {
                push_biography_option(&mut biography_options, "lidarr", Some(text.clone()), None);
                biography = Some(text);
                biography_source = Some("Lidarr metadata".into());
            }
        }
        if store_mapping && image_url.is_none() && artist.provider == "musicbrainz" {
            if let Some(qid) = links.iter().find_map(|link| wikidata_item_id(&link.url)) {
                if let Ok(Some((image, source))) =
                    tokio::time::timeout(Duration::from_secs(3), self.wikidata_portrait(&qid)).await
                {
                    push_image_option(&mut image_options, "wikimedia", Some(image.clone()));
                    image_url = Some(image);
                    links.push(ArtistExternalLink {
                        label: "Artist image (Wikimedia Commons)".into(),
                        url: source,
                        provider: Some("wikimedia".into()),
                    });
                }
            }
        }
        if artist.provider == "musicbrainz" {
            if let Some(image) = image_url.as_deref() {
                let _ = self.store.set_provider_cache(
                    "artists.portrait.artist.v1",
                    &artist.id,
                    &json!({"imageUrl":image}),
                    PROFILE_TTL,
                );
            }
        }
        let mut biography_entities = BTreeMap::new();
        // Names are filled for the Discogs text whichever source is shown, so the
        // user's source order can pick it without another load.
        if let (Some(text), Some(data)) = (
            biography_options
                .iter()
                .find(|option| option.source == "discogs")
                .map(|option| option.text.as_str()),
            discogs_profile_data.as_ref(),
        ) {
            biography_entities = self.cached_discogs_biography_entities(text, data).0;
        }
        let releases = self
            .discography(artist, None, credentials, browse)
            .await
            .unwrap_or_else(|error| {
                warnings.push(format!("Artist releases unavailable: {error}"));
                ArtistReleasePage {
                    artist: artist.clone(),
                    items: Vec::new(),
                    next_cursor: None,
                    source_coverage: Vec::new(),
                    warnings: vec![],
                }
            });
        warnings.extend(releases.warnings.iter().cloned());
        if artist.provider == "monochrome" {
            return Ok(ArtistProfile {
                artist: base_artist,
                begin_area: None,
                associated_area: None,
                biography,
                biography_source,
                biography_entities: BTreeMap::new(),
                image_url,
                biographies: biography_options,
                images: image_options,
                genres: dedupe(genres),
                tags: dedupe(tags),
                source_tags: dedupe_source_tags(source_tags),
                aliases: dedupe(aliases),
                links,
                top_tracks: Vec::new(),
                releases,
                discogs_available: false,
                lastfm_available: false,
                source_coverage: vec![ArtistSourceCoverage {
                    provider: "monochrome".into(),
                    status: "available".into(),
                    detail: "Monochrome artist profile and catalog discography loaded.".into(),
                    source_url: Some(format!(
                        "https://tracks.monochrome.st/artists/{}",
                        artist.id
                    )),
                }],
                warnings,
            });
        }
        let discogs_status = if discogs_available {
            (
                "available",
                "Explicitly linked Discogs artist data was loaded.",
            )
        } else if discogs_crosslink.is_none() {
            (
                "not linked",
                "No explicit Discogs cross-link is recorded for this identity.",
            )
        } else if discogs_configured {
            (
                "unavailable",
                "A Discogs identity is linked, but its details could not be loaded.",
            )
        } else {
            (
                "not configured",
                "Connect Discogs to load this linked artist profile.",
            )
        };
        let lastfm_configured = credentials
            .lastfm_api_key
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty());
        let lastfm_status = if lastfm_pro_required {
            (
                if lastfm_available {
                    "available"
                } else {
                    "unavailable"
                },
                lastfm_read::PRO_REQUIRED,
            )
        } else if lastfm_available {
            ("available", "Last.fm profile details loaded.")
        } else if lastfm_configured {
            (
                "unavailable",
                "Last.fm did not return profile details for this identity.",
            )
        } else {
            (
                "not configured",
                "Connect Last.fm to load tags and top tracks.",
            )
        };
        let mut source_coverage = vec![ArtistSourceCoverage {
            provider: artist.provider.clone(),
            status: "available".into(),
            detail: "Selected identity and source profile loaded.".into(),
            source_url: Some(base_artist.source_url.clone()),
        }];
        if artist.provider != "discogs" {
            source_coverage.push(ArtistSourceCoverage {
                provider: "discogs".into(),
                status: discogs_status.0.into(),
                detail: discogs_status.1.into(),
                source_url: discogs_crosslink
                    .as_ref()
                    .map(|id| format!("https://www.discogs.com/artist/{id}")),
            });
        }
        source_coverage.push(ArtistSourceCoverage {
            provider: "lastfm".into(),
            status: lastfm_status.0.into(),
            detail: lastfm_status.1.into(),
            source_url: Some("https://www.last.fm/".into()),
        });
        base_artist.source_url = if artist.provider == "musicbrainz" {
            format!("https://musicbrainz.org/artist/{}", artist.id)
        } else if artist.provider == "monochrome" {
            format!("https://tracks.monochrome.st/artists/{}", artist.id)
        } else {
            format!("https://www.discogs.com/artist/{}", artist.id)
        };
        Ok(ArtistProfile {
            artist: base_artist,
            begin_area,
            associated_area,
            biography,
            biography_source,
            biography_entities,
            image_url,
            biographies: biography_options,
            images: image_options,
            genres: dedupe(genres),
            tags: dedupe(tags),
            source_tags: dedupe_source_tags(source_tags),
            aliases: dedupe(aliases),
            links,
            top_tracks,
            releases,
            discogs_available,
            lastfm_available,
            source_coverage,
            warnings,
        })
    }

    async fn lastfm_artist_info(
        &self,
        artist: &ArtistRef,
        name: &str,
        key: &str,
    ) -> Result<Value, String> {
        let mut url = Url::parse(&self.endpoints.lastfm).map_err(|error| error.to_string())?;
        url.query_pairs_mut()
            .append_pair("method", "artist.getInfo");
        url.query_pairs_mut().append_pair("api_key", key);
        url.query_pairs_mut().append_pair("format", "json");
        if artist.provider == "musicbrainz" {
            url.query_pairs_mut().append_pair("mbid", &artist.id);
        } else {
            url.query_pairs_mut().append_pair("artist", name);
        }
        self.get_json("artists.profile.lastfm", &artist.id, url, PROFILE_TTL, None)
            .await
    }

    async fn lastfm_top_tracks(
        &self,
        artist: &ArtistRef,
        name: &str,
        key: &str,
    ) -> Result<Value, String> {
        let mut url = Url::parse(&self.endpoints.lastfm).map_err(|error| error.to_string())?;
        url.query_pairs_mut()
            .append_pair("method", "artist.getTopTracks");
        url.query_pairs_mut().append_pair("api_key", key);
        url.query_pairs_mut().append_pair("format", "json");
        if artist.provider == "musicbrainz" {
            url.query_pairs_mut().append_pair("mbid", &artist.id);
        } else {
            url.query_pairs_mut().append_pair("artist", name);
        }
        self.get_json("artists.tracks.lastfm", &artist.id, url, LIST_TTL, None)
            .await
    }

    pub async fn refresh_lastfm_top_track(
        &self,
        track: &Track,
        api_key: &str,
        progress: Option<&tokio::sync::watch::Sender<Option<Track>>>,
    ) -> Result<Option<Track>, String> {
        if !lastfm_top_track_metadata_available(track) {
            return Ok(None);
        }
        let mut request = track.clone();
        strip_unverified_lastfm_recording_proof(&self.store, &mut request);
        if let Some(provenance) = request.provenance.as_object_mut() {
            provenance.remove("playbackLastfmMusicBrainzProof");
            provenance.remove("playbackLastfmCandidates");
        }
        let mut refreshed = self
            .lastfm_top_track_info(&request, api_key)
            .await
            .ok()
            .flatten()
            .and_then(|info| lastfm_top_track_metadata(&request, &info))
            .unwrap_or(request);
        if let Some(progress) = progress {
            progress.send_replace(Some(refreshed.clone()));
        }
        let Some(artist) = lastfm_artist_ref(track) else {
            return Ok(Some(refreshed));
        };
        let candidate = refreshed.provenance["playbackLastfmCandidates"].is_object();
        let proof = if !candidate {
            None
        } else if artist.provider == "musicbrainz" {
            self.lastfm_recording_evidence(&refreshed, &artist.id).await
        } else if let Some((musicbrainz, relation)) =
            self.lastfm_artist_identity(&artist, &track.artist).await
        {
            self.lastfm_recording_evidence(&refreshed, &musicbrainz.id)
                .await
                .map(|mut proof| {
                    proof["artistIdentity"] = json!({
                        "artistRef":artist, "relationshipUrl":relation,
                    });
                    proof
                })
        } else {
            None
        };
        if let Some(proof) = proof {
            if cache_lastfm_recording_proof(&self.store, track, &proof).is_ok() {
                refreshed.provenance["playbackLastfmMusicBrainzProof"] = proof;
            }
        }
        Ok(Some(refreshed))
    }

    async fn lastfm_artist_identity(
        &self,
        artist: &ArtistRef,
        name: &str,
    ) -> Option<(ArtistRef, String)> {
        if let Some(cached) =
            catalog_artist_crosswalk::cached_musicbrainz_relation(&self.store, artist)
        {
            return Some(cached);
        }
        // Playback constructs a service per refresh. Avoid concurrent cold
        // discovery across queued tracks for the same catalog artist.
        type IdentityGate = tokio::sync::Mutex<()>;
        type IdentityGates =
            std::collections::HashMap<(usize, String), std::sync::Weak<IdentityGate>>;
        static GATES: std::sync::OnceLock<std::sync::Mutex<IdentityGates>> =
            std::sync::OnceLock::new();
        let key = format!("{}:{}", artist.provider, artist.id);
        let gate = {
            let mut gates = GATES.get_or_init(Default::default).lock().ok()?;
            gates.retain(|_, gate| gate.strong_count() > 0);
            let key = (Arc::as_ptr(&self.store) as usize, key.clone());
            if let Some(gate) = gates.get(&key).and_then(std::sync::Weak::upgrade) {
                gate
            } else {
                let gate = Arc::new(IdentityGate::new(()));
                gates.insert(key, Arc::downgrade(&gate));
                gate
            }
        };
        let _active = gate.try_lock().ok()?;
        if self
            .store
            .get_provider_cache(LASTFM_ARTIST_RETRY_CACHE, &key)
            .ok()
            .flatten()
            .is_some()
        {
            return None;
        }
        let retry_after = match tokio::time::timeout(
            Duration::from_millis(2500),
            self.lastfm_artist_identity_uncached(artist, name),
        )
        .await
        {
            Ok(Some(result)) => return Some(result),
            Ok(None) => 30,
            Err(_) => 120,
        };
        let _ = self.store.set_provider_cache(
            LASTFM_ARTIST_RETRY_CACHE,
            &key,
            &json!(true),
            retry_after,
        );
        None
    }

    async fn lastfm_artist_identity_uncached(
        &self,
        artist: &ArtistRef,
        name: &str,
    ) -> Option<(ArtistRef, String)> {
        let canonical = lastfm_artist_url(artist)?;
        match tokio::time::timeout(
            Duration::from_millis(1100),
            self.lastfm_musicbrainz_artist_for_url(&canonical),
        )
        .await
        {
            Ok(Ok(Some(musicbrainz))) => {
                catalog_artist_crosswalk::cache_verified_musicbrainz(
                    &self.store,
                    artist,
                    &musicbrainz.id,
                    &canonical,
                );
                return Some((musicbrainz, canonical));
            }
            // Do not work around a contradictory relationship through search.
            Ok(Err(())) => return None,
            Ok(Ok(None)) | Err(_) => {}
        }

        // A typed YouTube Music result can nominate a MusicBrainz identity.
        // The selected row's own provider ID still needs an explicit relation.
        let (candidates, _) = tokio::time::timeout(
            Duration::from_millis(800),
            youtube_music_catalog::search_artists(&self.store, name, 1, 5),
        )
        .await
        .ok()?
        .ok()?;
        let youtube = lastfm_youtube_artist_candidate(artist, name, &candidates)?;
        let musicbrainz = if let Some(known) =
            catalog_artist_crosswalk::cached_musicbrainz(&self.store, youtube)
        {
            known
        } else {
            let mut matches = tokio::time::timeout(
                Duration::from_millis(1800),
                catalog_artist_crosswalk::lookup(self, youtube, name),
            )
            .await
            .ok()?;
            matches.pop()?
        };
        let links = self
            .catalog_artist_identity_links(&musicbrainz)
            .await
            .ok()?;
        let relation = match catalog_artist_crosswalk::verified_relation_url(artist, &links) {
            Some(direct) => direct,
            None if artist.provider == youtube_music_catalog::PROVIDER => {
                let mut expanded = catalog_artist_crosswalk::expand_youtube_links(&links).await;
                expanded.sort_unstable();
                expanded.dedup();
                catalog_artist_crosswalk::verified_relation_url(artist, &expanded)?
            }
            None => return None,
        };
        catalog_artist_crosswalk::cache_verified_musicbrainz(
            &self.store,
            artist,
            &musicbrainz.id,
            &relation,
        );
        Some((musicbrainz, relation))
    }

    async fn lastfm_musicbrainz_artist_for_url(&self, url: &str) -> Result<Option<ArtistRef>, ()> {
        let Ok(data) = self
            .musicbrainz_json(
                "url",
                &[("resource", url.to_owned()), ("inc", "artist-rels".into())],
                "artists.lastfm-artist.musicbrainz-url.v1",
                url,
                LIST_TTL,
            )
            .await
        else {
            return Ok(None);
        };
        lastfm_musicbrainz_artist_url_relation(&data, url)
    }

    /// Names, timing and release context from a candidate can only refine
    /// retrieval. No recording ID, ISRC, version or runtime leave this method.
    pub async fn lastfm_catalog_retrieval_query(
        &self,
        track: &Track,
        candidates: &[Candidate],
    ) -> Result<String, &'static str> {
        if !lastfm_top_track_metadata_available(track)
            || track.provenance["playbackLastfmCandidates"].is_object()
            || lastfm_artist_proof_matches(
                &self.store,
                track,
                &track.provenance["playbackLastfmMusicBrainzProof"],
            )
        {
            return Err("not_sparse");
        }
        let lead = lastfm_catalog_song_lead(track, candidates)?;
        let artist = lastfm_artist_ref(track).ok_or("unverified")?;
        let musicbrainz = if artist.provider == "musicbrainz" {
            artist.clone()
        } else {
            self.lastfm_artist_identity(&artist, &track.artist)
                .await
                .ok_or("unverified")?
                .0
        };
        if artist.provider == youtube_music_catalog::PROVIDER && artist.id != lead.artist_id {
            return Err("conflict");
        }
        let youtube = ArtistRef {
            provider: youtube_music_catalog::PROVIDER.into(),
            id: lead.artist_id.to_owned(),
        };
        if let Some(cached) = catalog_artist_crosswalk::cached_musicbrainz(&self.store, &youtube) {
            if cached != musicbrainz {
                return Err("conflict");
            }
        } else {
            let cached_links = self.cached_catalog_artist_identity_links(&musicbrainz);
            let relation =
                match catalog_artist_crosswalk::verified_relation_url(&youtube, &cached_links) {
                    Some(relation) => relation,
                    None => {
                        let links = self
                            .catalog_artist_identity_links(&musicbrainz)
                            .await
                            .map_err(|_| "unverified")?;
                        catalog_artist_crosswalk::verified_relation_url(&youtube, &links)
                            .ok_or("unverified")?
                    }
                };
            catalog_artist_crosswalk::cache_verified_musicbrainz(
                &self.store,
                &youtube,
                &musicbrainz.id,
                &relation,
            );
        }

        let hints = LastfmRecordingHints {
            album: Some(lead.album),
            recording_id: None,
            duration: Some(lead.duration),
            single_artist: true,
        };
        self.lastfm_recording_evidence_with_hints(track, &musicbrainz.id, hints, true)
            .await
            .ok_or("unverified")?;
        let query = format!("{} {} {}", track.artist, track.title, lead.album);
        crate::youtube_web_search::safe_query_part(&query).map_err(|_| "unverified")?;
        Ok(query)
    }

    async fn lastfm_recording_evidence(&self, track: &Track, artist_id: &str) -> Option<Value> {
        self.lastfm_recording_evidence_with_hints(
            track,
            artist_id,
            LastfmRecordingHints::from_track(track),
            false,
        )
        .await
    }

    async fn lastfm_recording_evidence_with_hints(
        &self,
        track: &Track,
        artist_id: &str,
        hints: LastfmRecordingHints<'_>,
        require_recording_details: bool,
    ) -> Option<Value> {
        let search_limit = if require_recording_details { 25 } else { 100 };
        let (mut proof, details) = if let Some(recording_id) = hints.recording_id {
            // A valid Last.fm MBID nominates one record. Verify it directly,
            // so a preceding search cannot consume the MusicBrainz budget.
            let details = self.lastfm_recording_details(recording_id).await.ok()?;
            let proof = corroborate_lastfm_recordings(
                track,
                artist_id,
                hints,
                std::slice::from_ref(&details),
            )?;
            (proof, Some(details))
        } else {
            let query = format!(
                "recording:\"{}\" AND arid:{}",
                lucene_escape(&track.title),
                artist_id
            );
            let page = self
                .discovery_recording_search(&query, search_limit, 0)
                .await
                .ok()?;
            if require_recording_details
                && track.album.is_none()
                && page["recordings"]
                    .as_array()?
                    .iter()
                    .filter(|row| lastfm_primary_recording_matches(track, artist_id, row))
                    .take(2)
                    .count()
                    != 1
            {
                // A catalog hint cannot choose between two unversioned
                // recordings when the original request lacks release context.
                return None;
            }
            let proof = corroborate_lastfm_recording_with_hints(
                track,
                artist_id,
                hints,
                &page,
                search_limit,
            )?;
            let recording_id = proof["recordingMbid"].as_str()?;
            let details = tokio::time::timeout(
                if require_recording_details {
                    Duration::from_millis(1250)
                } else {
                    Duration::from_millis(700)
                },
                self.lastfm_recording_details(recording_id),
            )
            .await
            .ok()
            .and_then(Result::ok);
            if require_recording_details {
                corroborate_lastfm_recordings(
                    track,
                    artist_id,
                    LastfmRecordingHints {
                        recording_id: Some(recording_id),
                        ..hints
                    },
                    std::slice::from_ref(details.as_ref()?),
                )?;
            }
            (proof, details)
        };
        if !require_recording_details {
            if let Some(isrc) = details
                .as_ref()
                .and_then(|details| lastfm_verified_recording_isrc(track, &proof, details))
            {
                proof["isrc"] = json!(isrc);
                proof["isrcAuthority"] = json!("musicbrainz-exact-recording");
            }
        }
        Some(proof)
    }

    async fn lastfm_recording_details(&self, recording_id: &str) -> Result<Value, String> {
        self.musicbrainz_json(
            &format!("recording/{recording_id}"),
            &[("inc", "artist-credits+isrcs+releases".into())],
            "artists.lastfm-recording.musicbrainz.v2",
            recording_id,
            LIST_TTL,
        )
        .await
    }

    pub async fn lastfm_top_track_artwork(
        &self,
        track: &Track,
        api_key: &str,
    ) -> Result<Option<String>, String> {
        Ok(self
            .lastfm_top_track_info(track, api_key)
            .await?
            .and_then(|info| verified_lastfm_track_artwork(track, &info)))
    }

    async fn lastfm_top_track_info(
        &self,
        track: &Track,
        api_key: &str,
    ) -> Result<Option<Value>, String> {
        if !lastfm_top_track_metadata_available(track) {
            return Ok(None);
        }
        let mut url = Url::parse(&self.endpoints.lastfm).map_err(|error| error.to_string())?;
        url.query_pairs_mut()
            .append_pair("method", "track.getInfo")
            .append_pair("artist", &track.artist)
            .append_pair("track", &track.title)
            .append_pair("autocorrect", "1")
            .append_pair("api_key", api_key)
            .append_pair("format", "json");
        let cache_key = format!(
            "{:x}",
            Sha256::digest(format!("{}\0{}", track.artist, track.title))
        );
        let data = self
            .get_json("artists.track_info.lastfm", &cache_key, url, LIST_TTL, None)
            .await?;
        Ok(data.get("track").cloned())
    }

    /// Compact album index for browsing. Exact edition discovery remains lazy
    /// and the legacy all-editions API remains available for identity lookups.
    pub async fn get_artist_discography(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistReleasePage, String> {
        self.discography(artist, cursor, credentials, false).await
    }

    /// The artist page's albums: Lidarr's list stands in for a busy official server.
    pub async fn browse_artist_discography(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistReleasePage, String> {
        self.discography(artist, cursor, credentials, true).await
    }

    async fn discography(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        credentials: &ArtistCredentials,
        browse: bool,
    ) -> Result<ArtistReleasePage, String> {
        // Finish an older caller's all-editions cursor without changing its meaning.
        if cursor.is_some_and(|cursor| cursor.starts_with("r3:")) {
            return self.get_artist_releases(artist, cursor, credentials).await;
        }
        self.get_artist_releases_kind(artist, cursor, credentials, true, browse)
            .await
    }

    pub async fn get_artist_releases(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistReleasePage, String> {
        self.get_artist_releases_kind(artist, cursor, credentials, false, false)
            .await
    }

    async fn get_artist_releases_kind(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        credentials: &ArtistCredentials,
        album_index: bool,
        browse: bool,
    ) -> Result<ArtistReleasePage, String> {
        validate_artist_ref(artist)?;
        if artist.provider == crate::bandcamp_artist_catalog::PROVIDER {
            if cursor.is_some() {
                return Err("Bandcamp listing does not supply a continuation".into());
            }
            return crate::bandcamp_artist_catalog::profile(&self.store, artist)
                .await
                .map(|profile| profile.releases);
        }
        if artist.provider == youtube_music_catalog::PROVIDER {
            return youtube_music_catalog::discography(&self.store, artist, cursor).await;
        }
        if artist.provider == "monochrome" {
            let data = self
                .monochrome_json(
                    &format!("/artists/{}", artist.id),
                    "artists.profile.monochrome.v1",
                    &artist.id,
                    PROFILE_TTL,
                )
                .await?;
            let payload = data
                .get("artist")
                .filter(|value| value.is_object())
                .unwrap_or(&data);
            let mut seen_releases = std::collections::HashSet::new();
            let rows = ["albums", "releases", "singles", "compilations"]
                .iter()
                .filter_map(|key| {
                    payload
                        .get(*key)
                        .or_else(|| data.get(*key))
                        .and_then(Value::as_array)
                })
                .flat_map(|rows| rows.iter())
                .filter_map(parse_monochrome_release)
                .filter(|release| {
                    seen_releases
                        .insert((release.release.provider.clone(), release.release.id.clone()))
                })
                .collect::<Vec<_>>();
            return Ok(ArtistReleasePage {
                artist: artist.clone(),
                items: rows,
                next_cursor: None,
                source_coverage: vec![ArtistSourceCoverage {
                    provider: "monochrome".into(),
                    status: "available".into(),
                    detail: "Releases supplied by Monochrome; this list may be incomplete.".into(),
                    source_url: Some(format!(
                        "https://tracks.monochrome.st/artists/{}",
                        artist.id
                    )),
                }],
                warnings: credentials.warnings.clone(),
            });
        }
        let normalized_cursor = if album_index {
            cursor
                .map(|cursor| {
                    cursor
                        .strip_prefix("g1:")
                        .map(|rest| format!("r3:{rest}"))
                        .ok_or("Invalid discography cursor")
                })
                .transpose()?
        } else {
            cursor.map(str::to_owned)
        };
        let (mut mb_offset, mut discogs_page) = parse_release_cursor(normalized_cursor.as_deref())?;
        let mut warnings = credentials.warnings.clone();
        let mut source_coverage = Vec::new();
        let mut items = Vec::new();
        let (mbid, discogs_id) = match artist.provider.as_str() {
            // Supplementary releases for listening guests follow public crosswalk IDs
            // requested separately by the page. The source rows never use owner mappings.
            "musicbrainz" if crate::storage::is_listening_guest_call() => {
                (Some(artist.id.clone()), None)
            }
            "discogs" if crate::storage::is_listening_guest_call() => {
                (None, Some(artist.id.clone()))
            }
            "musicbrainz" => (
                Some(artist.id.clone()),
                self.store
                    .get_artist_mapping("musicbrainz", &artist.id)?
                    .and_then(|value| value.strip_prefix("discogs:").map(str::to_owned)),
            ),
            "discogs" => (
                self.store
                    .get_artist_mapping("discogs", &artist.id)?
                    .and_then(|value| value.strip_prefix("musicbrainz:").map(str::to_owned)),
                Some(artist.id.clone()),
            ),
            _ => return Err("Unsupported artist identity provider".into()),
        };
        // Separate providers can work concurrently; each still observes its
        // own rate limiter. No task is spawned after this request is dropped.
        let mb_request = async {
            if let (Some(mbid), Some(offset)) =
                (mbid.as_deref().filter(|id| valid_mbid(id)), mb_offset)
            {
                if album_index && browse {
                    self.browse_album_index(mbid, offset).await
                } else if album_index {
                    self.fetch_musicbrainz_album_index(mbid, offset)
                        .await
                        .map(|index| (index, false))
                } else {
                    self.fetch_musicbrainz_releases(mbid, offset, artist)
                        .await
                        .map(|page| (page, false))
                }
            } else {
                Ok(((Vec::new(), false, 0, false), false))
            }
        };
        let discogs_request = async {
            if let (Some(id), Some(page), Some(token)) = (
                discogs_id
                    .as_deref()
                    .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit())),
                discogs_page,
                credentials
                    .discogs_token
                    .as_deref()
                    .filter(|token| !token.trim().is_empty()),
            ) {
                self.fetch_discogs_releases(id, page, token, album_index)
                    .await
            } else {
                Ok((Vec::new(), false))
            }
        };
        let (mb_response, discogs_response) = tokio::join!(mb_request, discogs_request);
        if let Some(mbid) = mbid.filter(|id| valid_mbid(id)) {
            if let Some(offset) = mb_offset {
                match mb_response {
                    Ok(((page_items, _, _, partial), true)) => {
                        items.extend(page_items);
                        mb_offset = None;
                        source_coverage.push(ArtistSourceCoverage {
                            provider: "musicbrainz".into(),
                            status: "partial".into(),
                            detail: if partial {
                                "Part of the album list from Lidarr's copy of MusicBrainz. Release dates may be missing."
                            } else {
                                "Album list from Lidarr's copy of MusicBrainz. Release dates may be missing."
                            }
                            .into(),
                            source_url: Some(format!("https://musicbrainz.org/artist/{mbid}")),
                        });
                    }
                    Ok(((page_items, more, raw_len, partial), false)) => {
                        items.extend(page_items);
                        mb_offset = more.then(|| offset.saturating_add(raw_len));
                        if partial {
                            warnings.push(
                                "MusicBrainz release rows were incomplete or unrecognized.".into(),
                            );
                        }
                        source_coverage.push(ArtistSourceCoverage {
                            provider: "musicbrainz".into(),
                            status: if partial { "partial" } else { "available" }.into(),
                            detail: if partial {
                                "Some releases could not be read."
                            } else {
                                if album_index {
                                    "Album index loaded; edition details load on request."
                                } else {
                                    "Paginated release and track data loaded."
                                }
                            }
                            .into(),
                            source_url: Some(format!("https://musicbrainz.org/artist/{mbid}")),
                        });
                    }
                    Err(error) => {
                        // A new lightweight index must not discard fresh edition
                        // pages the user already loaded when the provider is down.
                        let cached = if album_index && offset == 0 {
                            self.cached_musicbrainz_editions(&mbid, artist)
                        } else {
                            Vec::new()
                        };
                        let has_cached = !cached.is_empty();
                        items.extend(cached);
                        log::warn!("MusicBrainz release lookup failed: {error}");
                        warnings.push(if has_cached {
                            "MusicBrainz album index is temporarily unavailable. Showing previously loaded editions; retry to refresh.".into()
                        } else {
                            "MusicBrainz releases are temporarily unavailable.".into()
                        });
                        source_coverage.push(ArtistSourceCoverage {
                            provider: "musicbrainz".into(),
                            status: if has_cached { "partial" } else { "unavailable" }.into(),
                            detail: if has_cached {
                                "Showing cached editions while the album index is unavailable."
                            } else {
                                "Release request failed."
                            }
                            .into(),
                            source_url: Some(format!("https://musicbrainz.org/artist/{mbid}")),
                        });
                    }
                }
            }
        } else {
            mb_offset = None;
            source_coverage.push(ArtistSourceCoverage {
                provider: "musicbrainz".into(),
                status: "not linked".into(),
                detail: "No explicit MusicBrainz identity link is recorded.".into(),
                source_url: None,
            });
        }
        if let Some(discogs_id) =
            discogs_id.filter(|id| id.chars().all(|character| character.is_ascii_digit()))
        {
            let url = format!("https://www.discogs.com/artist/{discogs_id}");
            if let Some(_token) = credentials
                .discogs_token
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                if let Some(page) = discogs_page {
                    match discogs_response {
                        Ok((page_items, more)) => {
                            items.extend(page_items);
                            discogs_page = more.then(|| page.saturating_add(1));
                            source_coverage.push(ArtistSourceCoverage {
                                provider: "discogs".into(),
                                status: "available".into(),
                                detail: "Paginated release data loaded.".into(),
                                source_url: Some(url),
                            });
                        }
                        Err(error) => {
                            log::warn!("Discogs releases unavailable: {error}");
                            warnings.push("Discogs releases are temporarily unavailable.".into());
                            source_coverage.push(ArtistSourceCoverage {
                                provider: "discogs".into(),
                                status: "unavailable".into(),
                                detail: "Release request failed.".into(),
                                source_url: Some(url),
                            });
                        }
                    }
                } else {
                    source_coverage.push(ArtistSourceCoverage {
                        provider: "discogs".into(),
                        status: "available".into(),
                        detail: "All Discogs release pages are loaded.".into(),
                        source_url: Some(url),
                    });
                }
            } else {
                discogs_page = None;
                source_coverage.push(ArtistSourceCoverage {
                    provider: "discogs".into(),
                    status: "not configured".into(),
                    detail:
                        "A linked Discogs identity exists; connect a token to load its releases."
                            .into(),
                    source_url: Some(url),
                });
            }
        } else {
            discogs_page = None;
            source_coverage.push(ArtistSourceCoverage {
                provider: "discogs".into(),
                status: "not linked".into(),
                detail: "No explicit Discogs identity link is recorded.".into(),
                source_url: None,
            });
        }
        let mut deduped: Vec<ArtistReleaseRef> = Vec::new();
        for item in items {
            if let Some(existing) = deduped
                .iter_mut()
                .find(|current| current.source_url == item.source_url)
            {
                for credit in item.credits {
                    if !existing.credits.iter().any(|known| {
                        known.name == credit.name
                            && known.role == credit.role
                            && known.credited_as == credit.credited_as
                    }) {
                        existing.credits.push(credit);
                    }
                }
            } else {
                deduped.push(item);
            }
        }
        let prefix = if album_index { "g1" } else { "r3" };
        let next_cursor = match (mb_offset, discogs_page) {
            (Some(mb), Some(discogs)) => Some(format!("{prefix}:{mb}:{discogs}")),
            (Some(mb), None) => Some(format!("{prefix}:{mb}:x")),
            (None, Some(discogs)) => Some(format!("{prefix}:x:{discogs}")),
            (None, None) => None,
        };
        Ok(ArtistReleasePage {
            artist: artist.clone(),
            items: deduped,
            next_cursor,
            source_coverage,
            warnings,
        })
    }

    /// Resolve a release identity into its ordered catalog tracklist for playback and queueing.
    /// No audio is fetched here; tracks carry `sourceKind=catalog` so playback may search
    /// public audio sources while acquisition still requires an explicit user action.
    async fn discogs_release_tracklist_data(
        &self,
        release_id: &str,
        token: &str,
    ) -> Result<Value, String> {
        self.discogs_json(
            &format!("releases/{release_id}"),
            &[],
            "artists.release-tracks.discogs-release",
            release_id,
            LIST_TTL,
            token,
        )
        .await
    }

    pub async fn discogs_navigation_edition(
        &self,
        mut release: ArtistReleaseRef,
        credentials: &ArtistCredentials,
    ) -> Result<(ArtistReleaseRef, Vec<Track>), String> {
        let id = &release.release.id;
        let expected_id = id.parse::<u64>().ok().filter(|id| *id > 0);
        if release.release.provider != "discogs"
            || expected_id.is_none()
            || trusted_discogs_release_entity(&release.source_url, id).as_deref() != Some("release")
        {
            return Err("Invalid Discogs release identity".into());
        }
        let token = credentials
            .discogs_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
            .ok_or("Connect a Discogs token to view this release tracklist")?;
        let data = self.discogs_release_tracklist_data(id, token).await?;
        if data["id"].as_u64() != expected_id {
            return Err("Discogs returned a different release".into());
        }
        release.title = data["title"]
            .as_str()
            .filter(|title| !title.trim().is_empty())
            .ok_or("Discogs did not provide a release title")?
            .to_owned();
        release.credits = discogs_credit_values(&data["artists"], &release.source_url, "Artist");
        let tracks = mark_library_album_snapshot(
            parse_discogs_release_tracks(&data, id, &release.source_url, false, None),
            discogs_album_track_count(&data),
        );
        Ok((release, tracks))
    }

    pub async fn get_release_tracks(
        &self,
        release: &ArtistReleaseRef,
        artist: &ArtistRef,
        credentials: &ArtistCredentials,
    ) -> Result<Vec<Track>, String> {
        self.get_release_tracks_with_artist_hint(release, Some(artist), credentials)
            .await
    }

    pub async fn get_release_tracks_with_artist_hint(
        &self,
        release: &ArtistReleaseRef,
        artist: Option<&ArtistRef>,
        credentials: &ArtistCredentials,
    ) -> Result<Vec<Track>, String> {
        if release.release.provider == youtube_music_catalog::PROVIDER {
            return youtube_music_catalog::release_tracks(&self.store, release).await;
        }
        if let Some(artist) = artist {
            validate_artist_ref(artist)?;
        } else if release.release.provider != "discogs"
            && !(release.release.provider == "musicbrainz"
                && crate::storage::is_listening_guest_call())
        {
            return Err("Artist identity is required for this release".into());
        }
        if release.release.provider == "monochrome" {
            let artist = artist.ok_or("Artist identity is required for this release")?;
            if artist.provider != "monochrome" || !valid_monochrome_id(&release.release.id) {
                return Err("Invalid Monochrome release identity".into());
            }
            let data = self
                .monochrome_json(
                    &format!("/releases/{}", release.release.id),
                    "artists.release-tracks.monochrome.v1",
                    &release.release.id,
                    LIST_TTL,
                )
                .await?;
            let payload = data
                .get("release")
                .filter(|value| value.is_object())
                .unwrap_or(&data);
            // Titles, credits, date and artwork come from the provider's answer alone: the
            // request's own release only says which one to ask for.
            let release = parse_monochrome_release(payload)
                .filter(|answered| answered.release.id == release.release.id)
                .unwrap_or_else(|| ArtistReleaseRef {
                    title: String::new(),
                    year: None,
                    release_date: None,
                    country: None,
                    label: None,
                    catalog_number: None,
                    format: None,
                    primary_type: None,
                    secondary_types: Vec::new(),
                    track_count: None,
                    tracks: Vec::new(),
                    artwork_urls: Vec::new(),
                    identity_links: Vec::new(),
                    source_url: String::new(),
                    credits: Vec::new(),
                    release: release.release.clone(),
                });
            let credited = release.credits.iter().find_map(|c| c.artist.as_ref());
            let tracks = parse_monochrome_release_tracks(payload, credited, &release);
            let paged = payload.get("complete").and_then(Value::as_bool) == Some(false)
                || payload.get("hasMore").and_then(Value::as_bool) == Some(true)
                || payload
                    .get("nextCursor")
                    .is_some_and(|cursor| !cursor.is_null() && cursor.as_str() != Some(""));
            let expected = if paged {
                None
            } else {
                payload
                    .get("numberOfTracks")
                    .or_else(|| payload.get("trackCount"))
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .or_else(|| {
                        payload
                            .get("tracks")
                            .and_then(Value::as_array)
                            .map(Vec::len)
                    })
            };
            return Ok(mark_library_album_snapshot(tracks, expected));
        }
        let edition = match release.release.provider.as_str() {
            "musicbrainz" => {
                if !valid_crosswalk_mbid(&release.release.id) {
                    return Err("Invalid MusicBrainz release identity".into());
                }
                let entity =
                    trusted_musicbrainz_release_entity(&release.source_url, &release.release.id)
                        .ok_or("MusicBrainz source URL does not match its release identity")?;
                let edition_id = match entity.as_str() {
                    "release" => release.release.id.clone(),
                    "release-group" => {
                        // The Lidarr adapter requires a single artist across
                        // the edition. Skip the request when the catalog row
                        // already identifies a joint or various-artist release.
                        let lidarr = if lidarr_supports_release_credits(&release.credits) {
                            self.lidarr_release_group(&release.release.id).await
                        } else {
                            None
                        };
                        let data = match lidarr {
                            Some(data) => data,
                            None => {
                                self.musicbrainz_json(
                                    &format!("release-group/{}", release.release.id),
                                    &[("inc", "releases+artist-credits".into())],
                                    "artists.release-group.musicbrainz",
                                    &release.release.id,
                                    LIST_TTL,
                                )
                                .await?
                            }
                        };
                        choose_representative_release(&data["releases"])
                            .ok_or("MusicBrainz release group has no representative edition")?
                    }
                    _ => return Err("Unsupported MusicBrainz release entity".into()),
                };
                if !valid_crosswalk_mbid(&edition_id) {
                    return Err("MusicBrainz returned an invalid edition identity".into());
                }
                let data = self
                    .musicbrainz_json(
                        &format!("release/{edition_id}"),
                        &[("inc", OFFICIAL_TRACKS_INC.into())],
                        "artists.release-tracks.musicbrainz",
                        &edition_id,
                        LIST_TTL,
                    )
                    .await?;
                if data["id"].as_str() == Some(edition_id.as_str()) {
                    self.record_library_url_links("album", "musicbrainz", &edition_id, &data);
                }
                let selected_name =
                    artist.and_then(|artist| selected_artist_name_for_release(release, artist));
                mark_library_album_snapshot(
                    parse_musicbrainz_release_tracks(
                        &data,
                        &edition_id,
                        &release.source_url,
                        entity == "release-group",
                        selected_name.as_deref(),
                    ),
                    musicbrainz_album_track_count(&data),
                )
            }
            "discogs" => {
                if release.release.id.is_empty()
                    || release.release.id.len() > 20
                    || !release.release.id.chars().all(|c| c.is_ascii_digit())
                {
                    return Err("Invalid Discogs release identity".into());
                }
                let entity =
                    trusted_discogs_release_entity(&release.source_url, &release.release.id)
                        .ok_or("Discogs source URL does not match its release identity")?;
                let token = credentials
                    .discogs_token
                    .as_deref()
                    .filter(|token| !token.trim().is_empty())
                    .ok_or("Connect a Discogs token to view this release tracklist")?;
                let (edition_id, data) = if entity == "master" {
                    let master = self
                        .discogs_json(
                            &format!("masters/{}", release.release.id),
                            &[],
                            "artists.release-tracks.discogs-master",
                            &release.release.id,
                            LIST_TTL,
                            token,
                        )
                        .await?;
                    let main_release = master["main_release"]
                        .as_u64()
                        .map(|id| id.to_string())
                        .or_else(|| master["main_release"].as_str().map(str::to_owned))
                        .filter(|id| {
                            !id.is_empty()
                                && id.len() <= 20
                                && id.chars().all(|c| c.is_ascii_digit())
                        })
                        .ok_or("Discogs master has no valid main release edition")?;
                    let data = self
                        .discogs_release_tracklist_data(&main_release, token)
                        .await?;
                    (main_release, data)
                } else {
                    let data = self
                        .discogs_release_tracklist_data(&release.release.id, token)
                        .await?;
                    (release.release.id.clone(), data)
                };
                let selected_name =
                    artist.and_then(|artist| selected_artist_name_for_release(release, artist));
                mark_library_album_snapshot(
                    parse_discogs_release_tracks(
                        &data,
                        &edition_id,
                        &release.source_url,
                        entity == "master",
                        selected_name.as_deref(),
                    ),
                    discogs_album_track_count(&data),
                )
            }
            _ => return Err("Unsupported release provider".into()),
        };
        Ok(edition)
    }

    fn cached_musicbrainz_editions(&self, mbid: &str, artist: &ArtistRef) -> Vec<ArtistReleaseRef> {
        let mut offset = 0u32;
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        // Read only existing unexpired pages; never start an edition crawl or
        // create another cache. One page is decoded at a time.
        for _ in 0..20 {
            let Some(data) = self
                .store
                .get_provider_cache(
                    "artists.releases.musicbrainz.v2",
                    &format!("{mbid}:{offset}"),
                )
                .ok()
                .flatten()
            else {
                break;
            };
            let (page, more, raw_len, partial) =
                parse_musicbrainz_release_page(&data, offset, artist);
            items.extend(
                page.into_iter()
                    .take(100)
                    .filter(|item| seen.insert(item.release.id.clone())),
            );
            if !more || partial || raw_len == 0 {
                break;
            }
            offset = offset.saturating_add(raw_len);
        }
        items
    }

    async fn fetch_musicbrainz_album_index(
        &self,
        mbid: &str,
        offset: u32,
    ) -> Result<(Vec<ArtistReleaseRef>, bool, u32, bool), String> {
        let namespace = "artists.discography.musicbrainz.v2";
        let key = format!("{mbid}:{offset}");
        let mut query = [
            ("artist", mbid.to_owned()),
            ("limit", ARTIST_LIST_PAGE_SIZE.to_string()),
            ("offset", offset.to_string()),
            ("inc", "artist-credits+url-rels".into()),
        ];
        let data = match self
            .musicbrainz_json("release-group", &query, namespace, &key, LIST_TTL)
            .await
        {
            Ok(data) => data,
            Err(error)
                if error.starts_with("Provider returned HTTP 400 ")
                    || error.starts_with("Provider returned HTTP 422 ") =>
            {
                // Some mirrors may reject relationship includes on browse requests.
                // The reduced response still supplies the artist's release index.
                query[3].1 = "artist-credits".into();
                self.musicbrainz_json("release-group", &query, namespace, &key, LIST_TTL)
                    .await?
            }
            Err(error) => return Err(error),
        };
        let rows = data["release-groups"].as_array();
        self.seed_artist_release_group_links(rows.into_iter().flatten());
        let raw_len = rows.map_or(0, Vec::len) as u32;
        let count = data["release-group-count"]
            .as_u64()
            .and_then(|count| u32::try_from(count).ok());
        let items: Vec<_> = rows
            .into_iter()
            .flatten()
            .filter_map(parse_musicbrainz_release_group)
            .filter(|release| valid_crosswalk_mbid(&release.release.id))
            .collect();
        let unique = items
            .iter()
            .map(|release| &release.release.id)
            .collect::<std::collections::HashSet<_>>()
            .len();
        let end = offset.checked_add(raw_len);
        let partial = rows.is_none()
            || count.is_none()
            || items.len() != raw_len as usize
            || unique != items.len()
            || end
                .zip(count)
                .is_none_or(|(end, count)| end > count || raw_len == 0 && end < count);
        let more = raw_len > 0 && end.zip(count).is_some_and(|(end, count)| end < count);
        Ok((items, more, raw_len, partial))
    }

    fn seed_artist_release_group_links<'a>(&self, groups: impl Iterator<Item = &'a Value>) {
        for group in groups.take(ARTIST_LIST_PAGE_SIZE as usize) {
            let Some(id) = group["id"].as_str().filter(|id| valid_crosswalk_mbid(id)) else {
                continue;
            };
            let links = catalog_release_relation_urls(group);
            if links.is_empty() {
                // An edition of this group may still carry links of its own.
                continue;
            }
            let key = format!("release-group-browse:{id}");
            let _ = self.store.set_provider_cache(
                "releases.catalog-identity.musicbrainz.v1",
                &key,
                &json!({ "id": id, "relations": group["relations"] }),
                PROFILE_TTL,
            );
        }
    }

    /// Exact editions are requested only when a user opens the edition picker.
    pub async fn get_release_editions(
        &self,
        release: &ArtistReleaseRef,
        artist: &ArtistRef,
        cursor: Option<&str>,
        _credentials: &ArtistCredentials,
    ) -> Result<ArtistReleasePage, String> {
        validate_artist_ref(artist)?;
        if release.release.provider != "musicbrainz"
            || !valid_crosswalk_mbid(&release.release.id)
            || trusted_musicbrainz_release_entity(&release.source_url, &release.release.id)
                .as_deref()
                != Some("release-group")
        {
            return Err("Edition browsing requires an exact MusicBrainz release group".into());
        }
        let offset = match cursor {
            None => 0,
            Some(cursor) => cursor
                .strip_prefix("e1:")
                .and_then(|cursor| cursor.split_once(':'))
                .filter(|(id, _)| *id == release.release.id)
                .and_then(|(_, offset)| offset.parse::<u32>().ok())
                .filter(|offset| *offset <= 100_000)
                .ok_or("Invalid release edition cursor")?,
        };
        let data = self
            .musicbrainz_json(
                "release",
                &[
                    ("release-group", release.release.id.clone()),
                    ("limit", ARTIST_LIST_PAGE_SIZE.to_string()),
                    ("offset", offset.to_string()),
                    ("inc", "artist-credits+labels+media+release-groups".into()),
                ],
                "artists.editions.musicbrainz.v1",
                &format!("{}:{offset}", release.release.id),
                LIST_TTL,
            )
            .await?;
        let (items, more, raw_len, partial) = parse_musicbrainz_release_page(&data, offset, artist);
        Ok(ArtistReleasePage {
            artist: artist.clone(),
            items,
            next_cursor: more.then(|| {
                format!(
                    "e1:{}:{}",
                    release.release.id,
                    offset.saturating_add(raw_len)
                )
            }),
            source_coverage: vec![ArtistSourceCoverage {
                provider: "musicbrainz".into(),
                status: if partial { "partial" } else { "available" }.into(),
                detail: "Edition details loaded on request.".into(),
                source_url: Some(release.source_url.clone()),
            }],
            warnings: if partial {
                vec!["Some MusicBrainz editions could not be read.".into()]
            } else {
                vec![]
            },
        })
    }

    async fn fetch_musicbrainz_releases(
        &self,
        mbid: &str,
        offset: u32,
        selected_artist: &ArtistRef,
    ) -> Result<(Vec<ArtistReleaseRef>, bool, u32, bool), String> {
        let query = vec![
            ("artist", mbid.to_owned()),
            ("limit", ARTIST_LIST_PAGE_SIZE.to_string()),
            ("offset", offset.to_string()),
            ("inc", "artist-credits+labels+media+release-groups".into()),
        ];
        let data = self
            .musicbrainz_json(
                "release",
                &query,
                "artists.releases.musicbrainz.v2",
                &format!("{mbid}:{offset}"),
                LIST_TTL,
            )
            .await?;
        Ok(parse_musicbrainz_release_page(
            &data,
            offset,
            selected_artist,
        ))
    }

    pub async fn navigation_musicbrainz_name_search(
        &self,
        name: &str,
    ) -> Result<(Vec<ArtistSearchResult>, bool), String> {
        let escaped = name.replace('\\', r"\\").replace('"', r#"\""#);
        let query = format!("artist:\"{escaped}\" OR alias:\"{escaped}\"");
        let cache_key = format!("artist-name:{query}");
        let regular_key = format!("{}:1:25", name.to_lowercase());
        let regular = self
            .store
            .get_provider_cache("artists.search.musicbrainz", &regular_key)?;
        let complete_alias_page = regular.filter(|data| {
            data["artists"].as_array().is_some_and(|rows| {
                data["count"].as_u64() == Some(rows.len() as u64)
                    && rows.iter().any(|row| {
                        row["aliases"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(vetted_musicbrainz_alias)
                            .any(|alias| exact_musicbrainz_alias(name, alias))
                    })
            })
        });
        let data = match complete_alias_page {
            Some(data) => data,
            None => {
                self.musicbrainz_json(
                    "artist",
                    &[("query", query), ("limit", "25".into())],
                    "artists.navigation.name-search.v1",
                    &cache_key,
                    SEARCH_TTL,
                )
                .await?
            }
        };
        let items = data["artists"]
            .as_array()
            .ok_or("MusicBrainz did not return artist results")?;
        let rows = items
            .iter()
            .filter_map(parse_musicbrainz_artist)
            .collect::<Vec<_>>();
        let complete =
            data["count"].as_u64() == Some(items.len() as u64) && items.len() == rows.len();
        Ok((rows, complete))
    }

    pub fn cached_navigation_musicbrainz_aliases(
        &self,
        artist: &ArtistRef,
        name: &str,
    ) -> Result<Vec<String>, String> {
        if artist.provider != "musicbrainz" || !valid_crosswalk_mbid(&artist.id) {
            return Ok(Vec::new());
        }
        let Some(profile) = self
            .store
            .get_provider_cache("artists.profile.musicbrainz", &artist.id)?
        else {
            return Ok(Vec::new());
        };
        if profile["id"].as_str() != Some(artist.id.as_str()) {
            return Ok(Vec::new());
        }
        let Some(primary) = profile["name"].as_str() else {
            return Ok(Vec::new());
        };
        let mut aliases: Vec<_> = profile["aliases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| {
                Some((
                    !value["primary"].as_bool().unwrap_or(false),
                    vetted_musicbrainz_alias(value)?,
                ))
            })
            .collect();
        if !crate::catalog_artist_corroboration::name_matches(primary, &[], name)
            && !aliases
                .iter()
                .any(|(_, alias)| exact_musicbrainz_alias(name, alias))
        {
            return Ok(Vec::new());
        }
        aliases.sort_by_key(|(non_primary, _)| *non_primary);
        Ok(std::iter::once(primary)
            .chain(aliases.into_iter().map(|(_, alias)| alias))
            .filter(|alias| !crate::catalog_artist_corroboration::name_matches(name, &[], alias))
            .map(str::to_owned)
            .collect())
    }

    pub async fn navigation_musicbrainz_releases(
        &self,
        artist: &ArtistRef,
    ) -> Result<Vec<ArtistReleaseRef>, String> {
        validate_artist_ref(artist)?;
        self.fetch_musicbrainz_album_index(&artist.id, 0)
            .await
            .map(|(items, _, _, _)| items)
    }

    pub async fn navigation_discogs_releases(
        &self,
        artist: &ArtistRef,
        credentials: &ArtistCredentials,
    ) -> Result<Vec<ArtistReleaseRef>, String> {
        validate_artist_ref(artist)?;
        let token = credentials
            .discogs_token
            .as_deref()
            .ok_or("Discogs is unavailable")?;
        self.fetch_discogs_releases(&artist.id, 1, token, true)
            .await
            .map(|(items, _)| items)
    }

    async fn fetch_discogs_releases(
        &self,
        discogs_id: &str,
        page: u32,
        token: &str,
        newest_first: bool,
    ) -> Result<(Vec<ArtistReleaseRef>, bool), String> {
        let query = vec![
            ("page", page.to_string()),
            ("per_page", ARTIST_LIST_PAGE_SIZE.to_string()),
            ("sort", "year".into()),
            (
                "sort_order",
                if newest_first { "desc" } else { "asc" }.into(),
            ),
        ];
        let data = self
            .discogs_json(
                &format!("artists/{discogs_id}/releases"),
                &query,
                if newest_first {
                    "artists.discography.discogs.v1"
                } else {
                    "artists.releases.discogs"
                },
                &format!("{discogs_id}:{page}"),
                LIST_TTL,
                token,
            )
            .await?;
        let raw_len = data["releases"].as_array().map_or(0, Vec::len);
        let pages = data["pagination"]["pages"].as_u64().unwrap_or(page as u64) as u32;
        let releases = data["releases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|value| discogs_main_artist_release(value, discogs_id))
            .filter_map(parse_discogs_release)
            .collect();
        Ok((releases, raw_len > 0 && page < pages))
    }

    pub async fn get_artist_tracks(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        _credentials: &ArtistCredentials,
    ) -> Result<ArtistTrackPage, String> {
        self.artist_recording_page(artist, cursor, None).await
    }

    pub async fn search_artist_tracks(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        query: &str,
    ) -> Result<ArtistTrackPage, String> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 120 {
            return Err("Track search must contain 1–120 characters".into());
        }
        self.artist_recording_page(artist, cursor, Some(query))
            .await
    }

    async fn artist_recording_page(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        title: Option<&str>,
    ) -> Result<ArtistTrackPage, String> {
        validate_artist_ref(artist)?;
        if artist.provider == youtube_music_catalog::PROVIDER {
            // The artist page itself lists only a handful of songs; the shelf's
            // own cursor reaches the rest.
            let mut page =
                youtube_music_catalog::artist_top_tracks(&self.store, artist, cursor).await?;
            if let Some(title) = title.map(str::to_lowercase) {
                page.items
                    .retain(|track| track.title.to_lowercase().contains(&title));
            }
            page.source = youtube_music_catalog::PROVIDER.into();
            return Ok(page);
        }
        let offset = parse_cursor(cursor)?;
        let mbid = musicbrainz_id_for(artist, &self.store)?.filter(|id| uuid_like(id));
        let Some(mbid) = mbid else {
            let provider = if artist.provider == "discogs" {
                "Discogs"
            } else {
                "Monochrome"
            };
            return Ok(ArtistTrackPage {
                artist: artist.clone(),
                items: Vec::new(),
                next_cursor: None,
                source: "MusicBrainz recordings".into(),
                warnings: vec![format!(
                    "This {provider} artist has no verified MusicBrainz link."
                )],
                catalog_search_available: false,
            });
        };
        let mut query = vec![
            ("limit", ARTIST_LIST_PAGE_SIZE.to_string()),
            ("offset", offset.to_string()),
        ];
        let (resource, cache_key) = if let Some(title) = title {
            let lookup = format!("arid:{mbid} AND recording:\"{}\"", lucene_escape(title));
            let cache_key = format!("{lookup}:{offset}");
            query.push(("query", lookup));
            ("artists.track-search.musicbrainz", cache_key)
        } else {
            query.extend([
                ("artist", mbid.clone()),
                ("inc", "artist-credits+isrcs+genres+tags".into()),
            ]);
            ("artists.tracks.musicbrainz", format!("{mbid}:{offset}"))
        };
        let data = self
            .musicbrainz_json("recording", &query, resource, &cache_key, LIST_TTL)
            .await?;
        let total = data["recording-count"]
            .as_u64()
            .or_else(|| data["count"].as_u64())
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| "MusicBrainz recording count is missing or invalid".to_owned())?;
        if let Some(provider_offset) = data.get(if title.is_some() {
            "offset"
        } else {
            "recording-offset"
        }) {
            let provider_offset = provider_offset
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| "MusicBrainz recording offset is invalid".to_owned())?;
            if provider_offset != offset {
                return Err("MusicBrainz recording offset did not match the requested page".into());
            }
        }
        let recordings = data["recordings"]
            .as_array()
            .ok_or_else(|| "MusicBrainz recording page is missing or invalid".to_owned())?;
        let raw_page_len = u32::try_from(recordings.len())
            .map_err(|_| "MusicBrainz recording page is too large".to_owned())?;
        if raw_page_len > ARTIST_LIST_PAGE_SIZE {
            return Err("MusicBrainz recording page exceeded the requested page size".into());
        }
        if raw_page_len == 0 && offset < total {
            return Err("MusicBrainz recording page made no progress".into());
        }
        let items = recordings
            .iter()
            .filter(|recording| {
                title.is_none()
                    || recording["artist-credit"]
                        .as_array()
                        .is_some_and(|credits| {
                            credits.iter().any(|credit| {
                                credit["artist"]["id"]
                                    .as_str()
                                    .is_some_and(|id| id.eq_ignore_ascii_case(&mbid))
                            })
                        })
            })
            .filter_map(|recording| parse_musicbrainz_recording(recording, artist))
            .collect::<Vec<_>>();
        let next_offset = offset
            .checked_add(raw_page_len)
            .ok_or_else(|| "MusicBrainz recording page offset overflowed".to_owned())?;
        if next_offset > total {
            return Err("MusicBrainz recording page exceeded the provider total".into());
        }
        let next = (next_offset < total).then(|| next_offset.to_string());
        Ok(ArtistTrackPage {
            artist: artist.clone(),
            items,
            next_cursor: next,
            source: "MusicBrainz recordings".into(),
            warnings: vec![],
            catalog_search_available: true,
        })
    }

    pub async fn get_artist_collaborations(
        &self,
        artist: &ArtistRef,
        cursor: Option<&str>,
        credentials: &ArtistCredentials,
    ) -> Result<ArtistCollaborationPage, String> {
        validate_artist_ref(artist)?;
        let offset = parse_cursor(cursor)? as usize;
        let mbid = musicbrainz_id_for(artist, &self.store)?;
        let mut warnings = credentials.warnings.clone();
        let mut source_coverage = Vec::new();
        let mut items = Vec::new();
        if let Some(mbid) = mbid.as_deref() {
            let source = format!("https://musicbrainz.org/artist/{mbid}");
            match self
                .musicbrainz_json(
                    &format!("artist/{mbid}"),
                    &[("inc", "artist-rels+label-rels".into())],
                    "artists.collaborations.musicbrainz.v2",
                    mbid,
                    PROFILE_TTL,
                )
                .await
            {
                Ok(data) => {
                    items.extend(parse_musicbrainz_artist_relations(&data, artist, &source));
                    source_coverage.push(ArtistSourceCoverage {
                        provider: "musicbrainz".into(),
                        status: "available".into(),
                        detail: "Artist relationships loaded.".into(),
                        source_url: Some(source),
                    });
                }
                Err(error) => {
                    warnings.push(format!("MusicBrainz relationships unavailable: {error}"));
                    source_coverage.push(ArtistSourceCoverage {
                        provider: "musicbrainz".into(),
                        status: "unavailable".into(),
                        detail: "Relationship request failed.".into(),
                        source_url: Some(source),
                    });
                }
            }
        } else {
            source_coverage.push(ArtistSourceCoverage {
                provider: "musicbrainz".into(),
                status: "not linked".into(),
                detail: "No explicit MusicBrainz identity link is recorded.".into(),
                source_url: None,
            });
        }
        let discogs_id = if artist.provider == "discogs" {
            Some(artist.id.clone())
        } else if crate::storage::is_listening_guest_call() {
            None
        } else {
            self.store
                .get_artist_mapping("musicbrainz", &artist.id)?
                .and_then(|mapping| mapping.strip_prefix("discogs:").map(str::to_owned))
        };
        if let Some(discogs_id) = discogs_id {
            let url = format!("https://www.discogs.com/artist/{discogs_id}");
            if let Some(token) = credentials
                .discogs_token
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                match self
                    .discogs_json(
                        &format!("artists/{discogs_id}"),
                        &[],
                        "artists.profile.discogs",
                        &discogs_id,
                        PROFILE_TTL,
                        token,
                    )
                    .await
                {
                    Ok(data) => {
                        items.extend(parse_discogs_artist_relations(&data, artist, &url));
                        items.extend(parse_discogs_alias_relations(&data, artist, &url));
                        source_coverage.push(ArtistSourceCoverage {
                            provider: "discogs".into(),
                            status: "available".into(),
                            detail: "Artist member and group relationships loaded.".into(),
                            source_url: Some(url),
                        });
                    }
                    Err(error) => {
                        warnings.push(format!("Discogs relationships unavailable: {error}"));
                        source_coverage.push(ArtistSourceCoverage {
                            provider: "discogs".into(),
                            status: "unavailable".into(),
                            detail: "Relationship request failed.".into(),
                            source_url: Some(url),
                        });
                    }
                }
            } else {
                warnings
                    .push("Connect Discogs to view linked member and group relationships.".into());
                source_coverage.push(ArtistSourceCoverage {
                    provider: "discogs".into(),
                    status: "not configured".into(),
                    detail: "A Discogs identity is linked, but no credential is available.".into(),
                    source_url: Some(url),
                });
            }
        } else {
            source_coverage.push(ArtistSourceCoverage {
                provider: "discogs".into(),
                status: "not linked".into(),
                detail: "No explicit Discogs identity link is recorded.".into(),
                source_url: None,
            });
        }
        let total = items.len();
        let page_items = items
            .into_iter()
            .skip(offset)
            .take(ARTIST_LIST_PAGE_SIZE as usize)
            .collect::<Vec<_>>();
        if total == 0
            && source_coverage
                .iter()
                .any(|coverage| coverage.status == "available")
        {
            warnings.push(
                "No artist-to-artist relationships are recorded by the available sources.".into(),
            );
        }
        Ok(ArtistCollaborationPage {
            artist: artist.clone(),
            next_cursor: (offset + page_items.len() < total)
                .then(|| (offset + page_items.len()).to_string()),
            items: page_items,
            source_coverage,
            warnings,
        })
    }

    pub async fn resolve_classical_work_composer(
        &self,
        composer: &str,
        title: &str,
        catalogue: Option<&str>,
    ) -> Result<Option<String>, String> {
        let composer = composer.trim();
        let title = title.trim();
        if !(1..=160).contains(&composer.len())
            || !(1..=512).contains(&title.len())
            || composer.chars().chain(title.chars()).any(char::is_control)
        {
            return Err("Invalid composer or work title".into());
        }
        let catalogue = catalogue.filter(|value| supported_work_catalogue(value));
        let subject = json!({"composer":composer,"title":title,"catalogue":catalogue});
        let cache_key = format!("{:x}", Sha256::digest(subject.to_string()));
        let namespace = "artists.classical-work-composer.verified.v1";
        if let Some(cached) = self.store.get_provider_cache(namespace, &cache_key)? {
            if cached["version"] == 1
                && cached["subject"] == subject
                && cached["works"].as_array().is_some_and(|works| {
                    !works.is_empty()
                        && works
                            .iter()
                            .all(|work| work.as_str().is_some_and(valid_mbid))
                })
            {
                if let Some(id) = cached["artistMbid"].as_str().filter(|id| valid_mbid(id)) {
                    return Ok(Some(id.to_owned()));
                }
            }
        }
        let retry_namespace = "artists.classical-work-composer.retry.v1";
        if self
            .store
            .get_provider_cache(retry_namespace, &cache_key)?
            .is_some()
        {
            return Ok(None);
        }
        let (id, works) = match tokio::time::timeout(
            Duration::from_secs(8),
            self.resolve_classical_work_composer_uncached(composer, title, catalogue),
        )
        .await
        {
            Ok(Ok(Some(verified))) => verified,
            outcome => {
                // A complete miss can wait longer than a timeout or a provider failure.
                let ttl = if matches!(outcome, Ok(Ok(None))) {
                    3600
                } else {
                    30
                };
                let _ =
                    self.store
                        .set_provider_cache(retry_namespace, &cache_key, &json!(true), ttl);
                return Ok(None);
            }
        };
        self.store.set_retained_provider_cache(namespace, &cache_key, &json!({
            "version":1,"subject":subject,"artistMbid":id,"works":works,"fetchedAt":chrono::Utc::now().timestamp()
        }))?;
        Ok(Some(id))
    }

    async fn resolve_classical_work_composer_uncached(
        &self,
        composer: &str,
        title: &str,
        catalogue: Option<&str>,
    ) -> Result<Option<(String, Vec<String>)>, String> {
        let query = match catalogue {
            Some(catalogue) => format!(
                "work:\"{}\" AND artist:\"{}\"",
                lucene_escape(catalogue),
                lucene_escape(composer)
            ),
            None => format!("work:\"{}\"", lucene_escape(title)),
        };
        let query_key = format!("{:x}", Sha256::digest(&query));
        let page = self
            .musicbrainz_json(
                "work",
                &[("query", query), ("limit", "12".into())],
                "artists.classical-work-search.musicbrainz.v1",
                &query_key,
                LIST_TTL,
            )
            .await?;
        let Some(candidates) = classical_work_candidates(&page, title, catalogue) else {
            return Ok(None);
        };
        let mut verified_id: Option<String> = None;
        let mut works = Vec::with_capacity(candidates.len());
        for id in candidates {
            let details = self
                .musicbrainz_json(
                    &format!("work/{id}"),
                    &[("inc", "artist-rels".into())],
                    "artists.classical-work-details.musicbrainz.v1",
                    id,
                    LIST_TTL,
                )
                .await?;
            if details["id"].as_str() != Some(id)
                || !exact_classical_work_title(&details, title, catalogue)
            {
                return Ok(None);
            }
            let Some(primary) = classical_work_composer_relation(&details) else {
                return Ok(None);
            };
            let Some(artist_id) = primary["id"].as_str().filter(|id| valid_mbid(id)) else {
                return Ok(None);
            };
            if verified_id
                .as_deref()
                .is_some_and(|known| known != artist_id)
            {
                return Ok(None);
            }
            if verified_id.is_none() && !classical_credit_matches(primary, composer) {
                let artist = self
                    .musicbrainz_json(
                        &format!("artist/{artist_id}"),
                        &[("inc", "aliases".into())],
                        "artists.classical-composer-aliases.musicbrainz.v1",
                        artist_id,
                        PROFILE_TTL,
                    )
                    .await?;
                if artist["id"].as_str() != Some(artist_id)
                    || !(classical_credit_matches(&artist, composer)
                        || artist["aliases"].as_array().is_some_and(|aliases| {
                            aliases.iter().take(128).any(|alias| {
                                alias["type"] == "Artist name"
                                    && classical_credit_matches(alias, composer)
                            })
                        }))
                {
                    return Ok(None);
                }
            }
            verified_id = Some(artist_id.to_owned());
            works.push(id.to_owned());
        }
        Ok(verified_id.map(|id| (id, works)))
    }

    pub async fn resolve_recording_metadata(
        &self,
        track: &Track,
        release: Option<&ArtistReleaseRef>,
        recording: Option<&ArtistRef>,
        credentials: &ArtistCredentials,
    ) -> Result<crate::metadata::MetadataReview, String> {
        crate::metadata::resolve_recording_metadata(self, track, release, recording, credentials)
            .await
    }

    pub async fn musicbrainz_recording_credits(&self, recording_id: &str) -> Result<Value, String> {
        if !valid_mbid(recording_id) {
            return Err("Invalid MusicBrainz recording ID".into());
        }
        let path = format!("recording/{recording_id}");
        let includes = [("inc", "artist-rels+work-rels+work-level-rels".into())];
        let recording = tokio::time::timeout(
            Duration::from_secs(10),
            self.musicbrainz_json(
                &path,
                &includes,
                "recording.credits.musicbrainz.v1",
                recording_id,
                LIST_TTL,
            ),
        )
        .await
        .map_err(|_| "MusicBrainz recording credits lookup timed out")??;
        if recording["id"].as_str() != Some(recording_id) {
            return Err("MusicBrainz returned a different recording than requested".into());
        }
        let title = recording["title"].as_str().unwrap_or_default();
        Ok(json!({
            "classicalWork": musicbrainz_work_context(&recording, title),
            "recordingRelations": musicbrainz_recording_relations(&recording),
        }))
    }

    pub async fn musicbrainz_recording_video_details(
        &self,
        recording_id: &str,
    ) -> Result<Value, String> {
        if !valid_mbid(recording_id) {
            return Err("Invalid MusicBrainz recording ID".into());
        }
        self.musicbrainz_json(
            &format!("recording/{recording_id}"),
            &[(
                "inc",
                "artist-credits+url-rels+work-rels+artist-rels".into(),
            )],
            "recording.video-link.musicbrainz.v1",
            recording_id,
            SEARCH_TTL,
        )
        .await
    }

    pub async fn discovery_recording_search(
        &self,
        query: &str,
        limit: usize,
        offset: u32,
    ) -> Result<Value, String> {
        self.musicbrainz_json(
            "recording",
            &[
                ("query", query.into()),
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
            ],
            "discovery.recording-search.musicbrainz",
            &format!("{limit}:{offset}:{query}"),
            SEARCH_TTL,
        )
        .await
    }

    pub async fn recording_search(&self, track: &Track) -> Result<Value, String> {
        let query = format!(
            "recording:\"{}\" AND artist:\"{}\"",
            lucene_escape(&track.title),
            lucene_escape(&track.artist)
        );
        self.musicbrainz_json(
            "recording",
            &[
                ("query", query),
                ("limit", "10".into()),
                ("inc", "artist-credits+isrcs+genres".into()),
            ],
            "metadata.recording-search.musicbrainz",
            &format!(
                "{}\u{1f}{}",
                track.artist.to_lowercase(),
                track.title.to_lowercase()
            ),
            SEARCH_TTL,
        )
        .await
    }

    /// The recordings MusicBrainz knows by this code, whatever their names are.
    pub async fn album_recordings_by_code(&self, isrc: &str) -> Result<Value, String> {
        let query = format!("isrc:\"{}\"", lucene_escape(isrc));
        self.musicbrainz_json(
            "recording",
            &[("query", query.clone()), ("limit", "12".into())],
            "navigation.recording-search.musicbrainz.v1",
            &query,
            SEARCH_TTL,
        )
        .await
    }

    pub async fn album_recording_search(
        &self,
        title: &str,
        performers: &[String],
        isrc: Option<&str>,
    ) -> Result<Value, String> {
        let mut query = format!("recording:\"{}\"", lucene_escape(title));
        for artist in performers {
            query.push_str(&format!(" AND artist:\"{}\"", lucene_escape(artist)));
        }
        if let Some(isrc) = isrc {
            query.push_str(&format!(" AND isrc:\"{}\"", lucene_escape(isrc)));
        }
        self.musicbrainz_json(
            "recording",
            &[("query", query.clone()), ("limit", "12".into())],
            "navigation.recording-search.musicbrainz.v1",
            &query,
            SEARCH_TTL,
        )
        .await
    }

    /// Adds review-only MusicBrainz suggestions to plainly labeled source chapters.
    /// A source chapter remains unverified unless one exact artist/title result is unique.
    pub async fn enrich_candidate_chapters(
        &self,
        candidate: &Candidate,
        _credentials: &ArtistCredentials,
    ) -> Candidate {
        let mut result = candidate.clone();
        let Some(chapters) = result.chapters.as_mut() else {
            return result;
        };
        for chapter in chapters.iter_mut().take(20) {
            let Some((artist, title)) = chapter.title.split_once(" - ") else {
                chapter.suggestion_confidence = Some("unverified_label".into());
                continue;
            };
            let (artist, title) = (artist.trim(), title.trim());
            if artist.is_empty() || title.is_empty() {
                chapter.suggestion_confidence = Some("unverified_label".into());
                continue;
            }
            let query_track = Track {
                artist: artist.to_owned(),
                title: title.to_owned(),
                duration_seconds: Some(chapter.end_seconds - chapter.start_seconds),
                ..Track::default()
            };
            let Ok(data) = self.recording_search(&query_track).await else {
                chapter.suggestion_confidence = Some("catalog_lookup_failed".into());
                continue;
            };
            let (suggestion, confidence) = chapter_suggestion(
                chapter,
                data["recordings"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            );
            chapter.suggested_track = suggestion;
            chapter.suggestion_confidence = Some(confidence);
        }
        result
    }

    /// Resolve public Spotify URL relations for an explicit Library save. This
    /// never performs a name search or treats a release-group as an edition.
    pub async fn resolve_library_spotify_link(&self, kind: &str, id: &str) -> Result<(), String> {
        if !matches!(kind, "artist" | "album")
            || id.len() != 22
            || !id.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err("Invalid Spotify identity".into());
        }
        let resource = format!("https://open.spotify.com/{kind}/{id}");
        let data = self
            .musicbrainz_json(
                "url",
                &[
                    ("resource", resource.clone()),
                    (
                        "inc",
                        if kind == "artist" {
                            "artist-rels".into()
                        } else {
                            "release-rels".into()
                        },
                    ),
                ],
                "library.spotify-url-relations",
                &format!("{kind}:{id}"),
                LIST_TTL,
            )
            .await?;
        if data["resource"].as_str() != Some(resource.as_str()) {
            return Err("Catalog URL identity does not match".into());
        }
        let target = if kind == "album" {
            let normalized =
                normalize_url_relations(&data).map_err(|_| "Incomplete catalog URL relations")?;
            exact_release_id(&normalized, id)
                .map_err(|_| "Album does not identify one exact edition")?
        } else {
            let ids = data["relations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["target-type"].as_str() == Some("artist"))
                .filter_map(|r| r["artist"]["id"].as_str())
                .filter(|id| valid_crosswalk_mbid(id))
                .collect::<std::collections::BTreeSet<_>>();
            if ids.len() != 1 {
                return Err("Artist URL does not identify one artist".into());
            }
            ids.first().unwrap().to_string()
        };
        self.store
            .link_library_entities(kind, "spotify", id, "musicbrainz", &target)
    }

    /// Return only already-cached relations for this exact MusicBrainz artist.
    /// Discovery uses this inline without issuing a per-result network request.
    pub fn cached_catalog_artist_identity_links(&self, artist: &ArtistRef) -> Vec<String> {
        if artist.provider != "musicbrainz" || !valid_crosswalk_mbid(&artist.id) {
            return vec![];
        }
        let mut links = std::collections::BTreeSet::new();
        for namespace in [
            "artists.profile.musicbrainz",
            "artists.catalog-identity.lidarr.v1",
            "artists.catalog-identity.musicbrainz.v1",
        ] {
            let Ok(Some(data)) = self.store.get_provider_cache(namespace, &artist.id) else {
                continue;
            };
            if data["id"].as_str() != Some(artist.id.as_str()) {
                continue;
            }
            links.extend(
                data["relations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|relation| relation["url"]["resource"].as_str())
                    .filter_map(catalog_artist_identity_url),
            );
        }
        links.into_iter().collect()
    }

    /// Fetch the explicit catalog URLs for an exact MusicBrainz artist. This
    /// lightweight request is separate from Search and artist page loading.
    pub async fn catalog_artist_identity_links(
        &self,
        artist: &ArtistRef,
    ) -> Result<Vec<String>, String> {
        if artist.provider != "musicbrainz" || !valid_crosswalk_mbid(&artist.id) {
            return Ok(vec![]);
        }
        let data = if let Ok(Some(data)) = self
            .store
            .get_provider_cache("artists.profile.musicbrainz", &artist.id)
        {
            data
        } else if let Ok(Some(data)) = self
            .store
            .get_provider_cache("artists.catalog-identity.lidarr.v1", &artist.id)
        {
            data
        } else if let Ok(data) = self.lidarr_get(&format!("artist/{}", artist.id), &[]).await {
            if let Some(data) = crate::lidarr_metadata::artist(&data)
                .filter(|data| data["id"].as_str() == Some(artist.id.as_str()))
            {
                self.record_library_url_links("artist", "musicbrainz", &artist.id, &data);
                let _ = self.store.set_provider_cache(
                    "artists.catalog-identity.lidarr.v1",
                    &artist.id,
                    &data,
                    PROFILE_TTL,
                );
                data
            } else {
                return self.catalog_artist_identity_links_musicbrainz(artist).await;
            }
        } else {
            return self.catalog_artist_identity_links_musicbrainz(artist).await;
        };
        if data["id"].as_str() != Some(artist.id.as_str()) {
            return Ok(vec![]);
        }
        if data["relations"]
            .as_array()
            .is_none_or(|relations| relations.is_empty())
        {
            return self.catalog_artist_identity_links_musicbrainz(artist).await;
        }
        Ok(data["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|relation| relation["url"]["resource"].as_str())
            .filter_map(catalog_artist_identity_url)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>())
    }

    async fn catalog_artist_identity_links_musicbrainz(
        &self,
        artist: &ArtistRef,
    ) -> Result<Vec<String>, String> {
        let data = self.musicbrainz_artist_identity_data(artist).await?;
        if data["id"].as_str() != Some(artist.id.as_str()) {
            return Ok(vec![]);
        }
        Ok(data["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|relation| relation["url"]["resource"].as_str())
            .filter_map(catalog_artist_identity_url)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect())
    }

    async fn musicbrainz_artist_identity_data(&self, artist: &ArtistRef) -> Result<Value, String> {
        self.musicbrainz_json(
            &format!("artist/{}", artist.id),
            &[("inc", "url-rels".into())],
            "artists.catalog-identity.musicbrainz.v1",
            &artist.id,
            PROFILE_TTL,
        )
        .await
    }

    /// Read MusicBrainz's own relation for this exact candidate. The callers
    /// supply the native channel URL from an already resolved YouTube Music
    /// anchor; a general YouTube upload channel is insufficient here.
    pub fn cached_musicbrainz_native_youtube_music_link(
        &self,
        artist: &ArtistRef,
        native_url: &str,
    ) -> Option<bool> {
        if artist.provider != "musicbrainz" || !valid_crosswalk_mbid(&artist.id) {
            return None;
        }
        let cached = |namespace| {
            let data = self
                .store
                .get_provider_cache(namespace, &artist.id)
                .ok()??;
            exact_native_youtube_music_relation(&data, &artist.id, native_url)
        };
        // The URL-only response is authoritative when retained. A profile
        // with no active relation cannot suppress this narrow verification.
        cached("artists.catalog-identity.musicbrainz.v1")
            .or_else(|| cached("artists.profile.musicbrainz").filter(|found| *found))
    }

    pub async fn musicbrainz_native_youtube_music_link(
        &self,
        artist: &ArtistRef,
        native_url: &str,
    ) -> Result<bool, String> {
        if artist.provider != "musicbrainz" || !valid_crosswalk_mbid(&artist.id) {
            return Ok(false);
        }
        if let Some(found) = self.cached_musicbrainz_native_youtube_music_link(artist, native_url) {
            return Ok(found);
        }
        let data = self.musicbrainz_artist_identity_data(artist).await?;
        Ok(exact_native_youtube_music_relation(&data, &artist.id, native_url).unwrap_or(false))
    }

    /// Find explicit streaming editions under this exact release or release group.
    /// Exact edition URLs are kept so callers can still open every track list.
    pub async fn catalog_release_identity_links(
        &self,
        release: &ArtistRef,
        source_url: &str,
    ) -> Result<Vec<String>, String> {
        if release.provider != "musicbrainz" || !valid_crosswalk_mbid(&release.id) {
            return Ok(vec![]);
        }
        let id = &release.id;
        let Some(entity) = trusted_musicbrainz_release_entity(source_url, id) else {
            return Ok(vec![]);
        };
        if entity == "release" {
            if let Ok(Some(data)) = self
                .store
                .get_provider_cache("artists.release-tracks.musicbrainz", id)
            {
                if data["id"].as_str() == Some(id.as_str()) {
                    return Ok(catalog_release_relation_urls(&data));
                }
            }
        }
        let (path, query) = if entity == "release-group" {
            (
                "release".to_owned(),
                vec![
                    ("release-group", id.clone()),
                    ("inc", "media+url-rels".into()),
                    ("limit", "25".into()),
                ],
            )
        } else {
            (format!("release/{id}"), vec![("inc", "url-rels".into())])
        };
        let data = self
            .musicbrainz_json(
                &path,
                &query,
                "releases.catalog-identity.musicbrainz.v1",
                &format!("{entity}:{id}"),
                PROFILE_TTL,
            )
            .await?;
        if entity == "release" {
            return if data["id"].as_str() == Some(id.as_str()) {
                Ok(catalog_release_relation_urls(&data))
            } else {
                Err("Release identity mismatch".into())
            };
        }
        // The browse endpoint scopes these editions to the exact release group.
        // Keep the links to concrete editions so callers can choose their track lists.
        let group_links = self
            .store
            .get_provider_cache(
                "releases.catalog-identity.musicbrainz.v1",
                &format!("release-group-browse:{id}"),
            )
            .ok()
            .flatten()
            .filter(|group| group["id"].as_str() == Some(id.as_str()))
            .map(|group| catalog_release_relation_urls(&group))
            .unwrap_or_default();
        Ok(group_links
            .into_iter()
            .chain(
                data["releases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|row| row["id"].as_str().is_some_and(valid_crosswalk_mbid))
                    .flat_map(catalog_release_relation_urls),
            )
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect())
    }

    fn record_library_url_links(&self, kind: &str, provider: &str, id: &str, data: &Value) {
        if crate::storage::is_listening_guest_call() {
            return;
        }
        let urls = data["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["url"]["resource"].as_str())
            .chain(
                data["urls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
        for resource in urls {
            let Ok(url) = reqwest::Url::parse(resource) else {
                continue;
            };
            if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
                continue;
            }
            let parts = url
                .path()
                .split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let (other, other_id) = match (url.host_str(), parts.as_slice()) {
                (Some("open.spotify.com"), [entity, other])
                    if *entity == kind
                        && other.len() == 22
                        && other.bytes().all(|b| b.is_ascii_alphanumeric()) =>
                {
                    ("spotify", (*other).to_owned())
                }
                (Some("musicbrainz.org"), [entity, other])
                    if (*entity == "artist" && kind == "artist"
                        || *entity == "release" && kind == "album")
                        && valid_crosswalk_mbid(other) =>
                {
                    ("musicbrainz", (*other).to_owned())
                }
                (Some("www.discogs.com" | "discogs.com"), [entity, other])
                    if *entity == "artist" && kind == "artist"
                        || *entity == "release" && kind == "album" =>
                {
                    let number = other.split('-').next().unwrap_or("");
                    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                        continue;
                    }
                    ("discogs", number.to_owned())
                }
                _ => continue,
            };
            let _ = self
                .store
                .link_library_entities(kind, provider, id, other, &other_id);
        }
    }
    /// Resolve a verified Spotify album occurrence to one exact MusicBrainz release
    /// occurrence. The caller must supply the complete album snapshot produced by
    /// RemotePlaylistService after account, paging, album-echo, and position checks.
    /// This reads catalog sidecar data only; it does not rewrite the Spotify Track.
    pub async fn verify_spotify_album_recording(
        &self,
        spotify_album: &Value,
        target_track_id: &str,
        target_album_position: u32,
    ) -> Result<ReleaseOccurrence, String> {
        validate_spotify_target(spotify_album, target_track_id, target_album_position)
            .map_err(|_| "Spotify album occurrence is incomplete or inconsistent".to_owned())?;
        let album_id = spotify_album["albumId"]
            .as_str()
            .ok_or_else(|| "Spotify album identity is missing".to_owned())?;
        let canonical_url = format!("https://open.spotify.com/album/{album_id}");
        let relation_data = self
            .musicbrainz_json(
                "url",
                &[
                    ("resource", canonical_url.clone()),
                    ("inc", "release-rels".into()),
                ],
                "artists.spotify-album-crosswalk.musicbrainz-url",
                &canonical_url,
                LIST_TTL,
            )
            .await?;
        let normalized_relations = normalize_url_relations(&relation_data)
            .map_err(|_| "MusicBrainz URL relation response is incomplete".to_owned())?;
        let release_id = exact_release_id(&normalized_relations, album_id).map_err(|_| {
            "Spotify album URL does not identify exactly one MusicBrainz release".to_owned()
        })?;
        let release_data = self
            .musicbrainz_json(
                &format!("release/{release_id}"),
                &[("inc", "recordings+artist-credits".into())],
                "artists.spotify-album-crosswalk.musicbrainz-release",
                &release_id,
                LIST_TTL,
            )
            .await?;
        let normalized_release = normalize_musicbrainz_release(&release_data)
            .map_err(|_| "MusicBrainz release occurrence list is incomplete".to_owned())?;
        let occurrence = resolve_occurrence(
            spotify_album,
            target_track_id,
            target_album_position,
            &normalized_relations,
            &normalized_release,
        )
        .map_err(|_| {
            "Spotify and MusicBrainz release occurrences do not safely align".to_owned()
        })?;
        let _ = self.store.link_library_entities(
            "album",
            "spotify",
            album_id,
            "musicbrainz",
            &occurrence.musicbrainz_release_id,
        );
        let occurrence_count = spotify_track_occurrence_count(spotify_album, target_track_id);
        self.store.set_provider_cache(
            "artists.release-tracks.musicbrainz",
            &release_id,
            &release_data,
            LIST_TTL,
        )?;
        write_verified_spotify_recording_sidecar(&self.store, &occurrence, occurrence_count)?;
        Ok(occurrence)
    }

    /// Optional alias warming: await inside the existing outer deadline/cancel future.
    /// Dropping this future cancels pending HTTP; playback reads cached profiles only.
    pub async fn prepare_verified_spotify_artist_profiles(&self, occurrence: &ReleaseOccurrence) {
        let mut seen = std::collections::HashSet::new();
        for credit in &occurrence.musicbrainz_artist_credits {
            if !valid_crosswalk_mbid(&credit.artist_id) || !seen.insert(&credit.artist_id) {
                continue;
            }
            let _ = self
                .musicbrainz_json(
                    &format!("artist/{}", credit.artist_id),
                    &[("inc", "aliases+genres+tags+artist-rels+url-rels".into())],
                    "artists.profile.musicbrainz",
                    &credit.artist_id,
                    PROFILE_TTL,
                )
                .await;
        }
    }

    /// Warm an explicit, exact Spotify-track to MusicBrainz-recording artist-ID
    /// crosswalk. The Spotify row is already stored and provider-normalized; the
    /// supplied recording MBID is only a locator. Playback consumes the cache
    /// written here and never performs these requests.
    pub async fn prepare_spotify_recording_credit_crosswalk(
        &self,
        track: &Track,
        recording_id: &str,
    ) -> Result<crate::artist_credit_aliases::SpotifyArtistCreditCrosswalkStatus, String> {
        if !valid_crosswalk_mbid(recording_id) {
            return Err("A MusicBrainz recording hint must be a valid recording ID".into());
        }
        let fingerprint = crate::artist_credit_aliases::spotify_artist_credit_fingerprint(track)
            .ok_or("The exact saved Spotify track does not have complete verified artist identities and duration")?;
        let recording = self
            .musicbrainz_json(
                &format!("recording/{recording_id}"),
                &[("inc", "artist-credits+isrcs".into())],
                crate::artist_credit_aliases::spotify_recording_credit_raw_cache_namespace(),
                recording_id,
                LIST_TTL,
            )
            .await?;
        if recording.get("id").and_then(Value::as_str) != Some(recording_id) {
            return Err("MusicBrainz returned a different recording than requested".into());
        }
        let credits = recording
            .get("artist-credit")
            .and_then(Value::as_array)
            .filter(|credits| !credits.is_empty() && credits.len() <= 16)
            .ok_or("MusicBrainz returned an incomplete recording artist credit")?;
        let mut seen = std::collections::HashSet::new();
        for credit in credits {
            let mbid = credit
                .get("artist")
                .and_then(|artist| artist.get("id"))
                .and_then(Value::as_str)
                .filter(|id| valid_crosswalk_mbid(id))
                .ok_or("MusicBrainz returned an artist credit without a valid artist ID")?;
            if !seen.insert(mbid.to_owned()) {
                continue;
            }
            self.musicbrainz_json(
                &format!("artist/{mbid}"),
                &[("inc", "aliases+genres+tags+artist-rels+url-rels".into())],
                crate::artist_credit_aliases::spotify_recording_credit_profile_cache_namespace(),
                mbid,
                PROFILE_TTL,
            )
            .await?;
        }
        let latest_track = self
            .store
            .get_library_track(&track.id)?
            .ok_or("The Spotify track was removed from the library during verification")?;
        if crate::artist_credit_aliases::spotify_artist_credit_fingerprint(&latest_track).as_ref()
            != Some(&fingerprint)
        {
            return Err("The saved Spotify track changed during recording verification".into());
        }
        // Verify only after every exact raw response is in the provider cache.
        // The helper rechecks all IDs, order, title, duration, ISRC and canonical
        // Spotify URLs before writing the playback sidecar.
        crate::artist_credit_aliases::write_verified_spotify_artist_credit_recording(
            &self.store,
            track,
            recording_id,
        )
    }

    /// Invalidate only after the caller has validated repeated complete album reads.
    /// A missing or repeated target must supersede an older unique index entry.
    pub fn invalidate_verified_spotify_recording(
        &self,
        album_id: &str,
        track_id: &str,
        occurrence_count: usize,
    ) -> Result<(), String> {
        invalidate_verified_spotify_recording_sidecar(
            &self.store,
            album_id,
            track_id,
            occurrence_count,
        )
    }

    /// Read only the versioned, source-anchored sidecar written by the exact album
    /// verifier. Album ID is required to prevent same-track-ID cross-album reuse.
    pub fn get_verified_spotify_recording(
        &self,
        spotify_album_id: &str,
        spotify_track_id: &str,
        target_album_position: u32,
    ) -> Result<Option<ReleaseOccurrence>, String> {
        if !valid_spotify_id(spotify_album_id)
            || !valid_spotify_id(spotify_track_id)
            || target_album_position == 0
        {
            return Ok(None);
        }
        let cache_key = verified_spotify_occurrence_key(
            spotify_album_id,
            spotify_track_id,
            target_album_position,
        );
        let Some(payload) = self
            .store
            .get_provider_cache("artists.spotify-album-crosswalk.verified-v2", &cache_key)?
        else {
            return Ok(None);
        };
        let occurrence: ReleaseOccurrence = serde_json::from_value(payload)
            .map_err(|_| "Verified Spotify recording sidecar is invalid".to_owned())?;
        if occurrence.spotify_album_id != spotify_album_id
            || occurrence.spotify_track_id != spotify_track_id
            || occurrence.spotify_position != target_album_position
        {
            return Ok(None);
        }
        Ok(Some(occurrence))
    }

    /// Resolve by provider album + track ID only when the complete source album
    /// proved this ID occurs exactly once. Ambiguous marker entries never return a mapping.
    pub fn get_verified_spotify_recording_by_album_track(
        &self,
        spotify_album_id: &str,
        spotify_track_id: &str,
    ) -> Result<Option<ReleaseOccurrence>, String> {
        read_verified_spotify_recording_sidecar(&self.store, spotify_album_id, spotify_track_id)
    }

    pub async fn json_for_metadata(
        &self,
        provider: &str,
        path: &str,
        namespace: &str,
        cache_key: &str,
        token: Option<&str>,
    ) -> Result<Value, String> {
        match provider {
            "musicbrainz" => {
                self.musicbrainz_json(path, &[], namespace, cache_key, PROFILE_TTL)
                    .await
            }
            "discogs" => {
                let token = token
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Connect a Discogs token to resolve Discogs release metadata")?;
                self.discogs_json(path, &[], namespace, cache_key, PROFILE_TTL, token)
                    .await
            }
            "coverart" => {
                let url = Url::parse(&format!("{}/{path}", self.endpoints.cover_art))
                    .map_err(|error| error.to_string())?;
                self.get_json(namespace, cache_key, url, PROFILE_TTL, None)
                    .await
            }
            _ => Err("Unsupported metadata provider".into()),
        }
    }
}

fn invalidate_verified_spotify_recording_sidecar(
    store: &Store,
    album_id: &str,
    track_id: &str,
    occurrence_count: usize,
) -> Result<(), String> {
    if !valid_spotify_id(album_id) || !valid_spotify_id(track_id) || occurrence_count == 1 {
        return Err("Invalid Spotify crosswalk invalidation evidence".into());
    }
    store.set_provider_cache(
        "artists.spotify-album-crosswalk.verified-v2",
        &verified_spotify_album_track_key(album_id, track_id),
        &json!({"status":"ambiguous", "spotifyAlbumId":album_id,
            "spotifyTrackId":track_id, "occurrenceCount":occurrence_count}),
        LIST_TTL,
    )?;
    Ok(())
}

/// Persist exact-position provenance and an album+track index only when the
/// complete album proves that provider ID is unique. Duplicates get a tombstone
/// so an older unique entry cannot be reused after the album snapshot changes.
pub fn write_verified_spotify_recording_sidecar(
    store: &Store,
    occurrence: &ReleaseOccurrence,
    occurrence_count: usize,
) -> Result<(), String> {
    if occurrence_count == 0 {
        return Err("Verified Spotify occurrence is absent from its album".into());
    }
    let payload = serde_json::to_value(occurrence)
        .map_err(|_| "Verified Spotify recording sidecar could not be encoded".to_owned())?;
    let index_key = verified_spotify_album_track_key(
        &occurrence.spotify_album_id,
        &occurrence.spotify_track_id,
    );
    let album_track_payload = if occurrence_count == 1 {
        payload.clone()
    } else {
        serde_json::json!({
            "status":"ambiguous",
            "spotifyAlbumId":occurrence.spotify_album_id,
            "spotifyTrackId":occurrence.spotify_track_id,
            "occurrenceCount":occurrence_count
        })
    };
    store.set_provider_cache(
        "artists.spotify-album-crosswalk.verified-v2",
        &index_key,
        &album_track_payload,
        LIST_TTL,
    )?;
    let position_key = verified_spotify_occurrence_key(
        &occurrence.spotify_album_id,
        &occurrence.spotify_track_id,
        occurrence.spotify_position,
    );
    store.set_provider_cache(
        "artists.spotify-album-crosswalk.verified-v2",
        &position_key,
        &payload,
        LIST_TTL,
    )?;
    Ok(())
}

/// Read the unique verified sidecar without network access, suitable for the
/// metadata alias consumer. Malformed, ambiguous, stale, or identity-mismatched
/// cache payloads return no mapping.
pub fn read_verified_spotify_recording_sidecar(
    store: &Store,
    spotify_album_id: &str,
    spotify_track_id: &str,
) -> Result<Option<ReleaseOccurrence>, String> {
    if !valid_spotify_id(spotify_album_id) || !valid_spotify_id(spotify_track_id) {
        return Ok(None);
    }
    let key = verified_spotify_album_track_key(spotify_album_id, spotify_track_id);
    let Some(payload) =
        store.get_provider_cache("artists.spotify-album-crosswalk.verified-v2", &key)?
    else {
        return Ok(None);
    };
    if payload["status"].as_str() == Some("ambiguous") {
        return Ok(None);
    }
    let Ok(occurrence) = serde_json::from_value::<ReleaseOccurrence>(payload) else {
        return Ok(None);
    };
    if occurrence.spotify_album_id != spotify_album_id
        || occurrence.spotify_track_id != spotify_track_id
        || occurrence.spotify_position == 0
        || !valid_crosswalk_mbid(&occurrence.musicbrainz_release_id)
        || !valid_crosswalk_mbid(&occurrence.musicbrainz_recording_id)
        || !valid_crosswalk_mbid(&occurrence.musicbrainz_track_id)
        || occurrence.spotify_title.trim().is_empty()
        || occurrence.spotify_title.len() > 512
        || occurrence.spotify_artist.len() > 1024
        || occurrence
            .spotify_duration_ms
            .is_some_and(|duration| duration == 0 || duration > 86_400_000)
        || occurrence.musicbrainz_title.trim().is_empty()
        || occurrence.musicbrainz_title.len() > 512
        || occurrence.musicbrainz_artist.len() > 1024
        || occurrence
            .musicbrainz_duration_ms
            .is_some_and(|duration| duration == 0 || duration > 86_400_000)
        || occurrence.medium_position == 0
        || occurrence.medium_track_position == 0
    {
        return Ok(None);
    }
    if occurrence.musicbrainz_artist_credits.is_empty()
        || occurrence.musicbrainz_artist_credits.len() > 32
        || occurrence.musicbrainz_artist_credits.iter().any(|credit| {
            !valid_crosswalk_mbid(&credit.artist_id)
                || credit.name.trim().is_empty()
                || credit.name.len() > 512
                || credit.joinphrase.len() > 128
        })
    {
        return Ok(None);
    }
    let primary_key = verified_spotify_occurrence_key(
        spotify_album_id,
        spotify_track_id,
        occurrence.spotify_position,
    );
    let Some(primary) =
        store.get_provider_cache("artists.spotify-album-crosswalk.verified-v2", &primary_key)?
    else {
        return Ok(None);
    };
    let Ok(primary) = serde_json::from_value::<ReleaseOccurrence>(primary) else {
        return Ok(None);
    };
    if primary != occurrence {
        return Ok(None);
    }
    Ok(Some(occurrence))
}

fn verified_spotify_occurrence_key(album_id: &str, track_id: &str, position: u32) -> String {
    format!("{album_id}:{track_id}:{position}")
}
fn verified_spotify_album_track_key(album_id: &str, track_id: &str) -> String {
    format!("{album_id}:{track_id}")
}

fn parse_musicbrainz_artist(value: &Value) -> Option<ArtistSearchResult> {
    let id = value["id"].as_str()?.to_owned();
    let name = value["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())?
        .to_owned();
    Some(ArtistSearchResult {
        artist: ArtistRef {
            provider: "musicbrainz".into(),
            id: id.clone(),
        },
        name,
        image_url: None,
        sort_name: value["sort-name"].as_str().map(str::to_owned),
        name_aliases: value["aliases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|alias| {
                Some(ArtistNameAlias {
                    name: vetted_musicbrainz_alias(alias)?.to_owned(),
                    locale: alias["locale"].as_str().map(str::to_owned),
                    primary: alias["primary"].as_bool().unwrap_or(false),
                })
            })
            .collect(),
        disambiguation: nonempty(value["disambiguation"].as_str()),
        artist_type: value["type"].as_str().map(str::to_owned),
        country: value["country"]
            .as_str()
            .or(value["area"]["name"].as_str())
            .map(str::to_owned),
        begin_date: value["life-span"]["begin"].as_str().map(str::to_owned),
        end_date: value["life-span"]["end"].as_str().map(str::to_owned),
        score: value["score"]
            .as_f64()
            .or_else(|| value["score"].as_str().and_then(|s| s.parse().ok())),
        source_url: format!("https://musicbrainz.org/artist/{id}"),
    })
}

fn valid_monochrome_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn monochrome_id(value: &Value, names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| {
            value.get(*name).and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|id| id.to_string()))
            })
        })
        .filter(|id| valid_monochrome_id(id))
}

fn parse_monochrome_artist(value: &Value) -> Option<ArtistSearchResult> {
    let id = monochrome_id(value, &["artistId", "id"])?;
    let name = value
        .get("displayName")
        .or_else(|| value.get("name"))?
        .as_str()?
        .trim();
    if name.is_empty() {
        return None;
    }
    let source_url = format!("https://tracks.monochrome.st/artists/{id}");
    Some(ArtistSearchResult {
        artist: ArtistRef {
            provider: "monochrome".into(),
            id,
        },
        name: name.into(),
        image_url: value
            .get("artwork")
            .or_else(|| value.get("imageUrl"))
            .or_else(|| value.get("coverArt"))
            .or_else(|| value.get("avatar"))
            .or_else(|| value.get("picture"))
            .and_then(Value::as_str)
            .and_then(secure_url),
        name_aliases: Vec::new(),
        sort_name: value
            .get("sortName")
            .and_then(Value::as_str)
            .map(str::to_owned),
        disambiguation: None,
        artist_type: value.get("type").and_then(Value::as_str).map(str::to_owned),
        country: None,
        begin_date: None,
        end_date: None,
        score: value.get("score").and_then(Value::as_f64),
        source_url,
    })
}

pub fn parse_monochrome_release(value: &Value) -> Option<ArtistReleaseRef> {
    let id = monochrome_id(value, &["releaseId", "id"])?;
    let title = value
        .get("title")
        .or_else(|| value.get("name"))?
        .as_str()?
        .trim();
    if title.is_empty() {
        return None;
    }
    let source_url = format!("https://tracks.monochrome.st/releases/{id}");
    let mut artist_values = value
        .get("artists")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| {
            value
                .get("artist")
                .filter(|v| v.is_object())
                .cloned()
                .into_iter()
                .collect()
        });
    if artist_values.is_empty() {
        if let Some(names) = value.get("artistNames").and_then(Value::as_array) {
            let ids = value.get("artistIds").and_then(Value::as_array);
            artist_values = names
                .iter()
                .enumerate()
                .filter_map(|(index, name)| {
                    let name = name.as_str()?;
                    let id = ids
                        .and_then(|ids| ids.get(index))
                        .cloned()
                        .unwrap_or(Value::Null);
                    Some(json!({"name":name,"artistId":id}))
                })
                .collect();
        }
    }
    let credits = artist_values
        .into_iter()
        .filter_map(|artist| {
            let name = artist
                .get("displayName")
                .or_else(|| artist.get("name"))?
                .as_str()?
                .trim();
            if name.is_empty() {
                return None;
            }
            let artist_ref = monochrome_id(&artist, &["artistId", "id"]).map(|id| ArtistRef {
                provider: "monochrome".into(),
                id,
            });
            Some(ArtistCredit {
                name: name.into(),
                artist: artist_ref,
                role: "artist credit".into(),
                credited_as: None,
                join_phrase: None,
                source_url: source_url.clone(),
            })
        })
        .collect();
    let release_date = value
        .get("releaseDate")
        .or_else(|| value.get("date"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(ArtistReleaseRef {
        identity_links: Vec::new(),
        release: ArtistRef {
            provider: "monochrome".into(),
            id,
        },
        title: title.into(),
        year: release_date.as_deref().and_then(year_from_date),
        release_date,
        country: None,
        label: value
            .get("label")
            .and_then(Value::as_str)
            .map(str::to_owned),
        catalog_number: None,
        format: None,
        secondary_types: Vec::new(),
        primary_type: value
            .get("releaseType")
            .or_else(|| value.get("type"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        track_count: value
            .get("numberOfTracks")
            .or_else(|| value.get("trackCount"))
            .and_then(Value::as_u64)
            .map(|n| n.min(u32::MAX as u64) as u32),
        tracks: Vec::new(),
        artwork_urls: value
            .get("artwork")
            .or_else(|| value.get("cover"))
            .or_else(|| value.get("coverArt"))
            .or_else(|| value.get("image"))
            .or_else(|| value.get("imageUrl"))
            .and_then(Value::as_str)
            .and_then(secure_url)
            .into_iter()
            .collect(),
        source_url,
        credits,
    })
}

/// Per-track credits from a Monochrome release tracklist row. Classical
/// compilations credit a dozen composers at release level; each row carries
/// its own composer/performers, which are the recording's real credits.
fn monochrome_track_credits(raw: &Value, source_url: &str) -> Vec<ArtistCredit> {
    let mut values: Vec<Value> = raw
        .get("artists")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if values.is_empty() {
        if let Some(artist) = raw.get("artist").filter(|value| value.is_object()) {
            values.push(artist.clone());
        }
    }
    if values.is_empty() {
        if let Some(names) = raw.get("artistNames").and_then(Value::as_array) {
            let ids = raw.get("artistIds").and_then(Value::as_array);
            values = names
                .iter()
                .enumerate()
                .filter_map(|(index, name)| {
                    let name = name.as_str()?;
                    let id = ids
                        .and_then(|ids| ids.get(index))
                        .cloned()
                        .unwrap_or(Value::Null);
                    Some(json!({"name":name,"artistId":id}))
                })
                .collect();
        }
    }
    if values.is_empty() {
        if let Some(name) = raw.get("artist").and_then(Value::as_str) {
            values.push(json!({"name":name}));
        }
    }
    let mut credits: Vec<ArtistCredit> = Vec::new();
    for artist in values.into_iter().take(32) {
        let Some(name) = artist
            .get("displayName")
            .or_else(|| artist.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty() && name.len() <= 512)
        else {
            continue;
        };
        if credits.iter().any(|credit| credit.name == name) {
            continue;
        }
        credits.push(ArtistCredit {
            name: name.into(),
            artist: monochrome_id(&artist, &["artistId", "id"]).map(|id| ArtistRef {
                provider: "monochrome".into(),
                id,
            }),
            role: "artist credit".into(),
            credited_as: None,
            join_phrase: None,
            source_url: source_url.to_owned(),
        });
    }
    credits
}

/// Monochrome audio is addressed by its numeric catalog track ID.
fn monochrome_track_url(id: &str) -> Option<String> {
    ((17..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| format!("https://tracks.monochrome.st/track/{id}"))
}

pub fn parse_monochrome_release_tracks(
    value: &Value,
    artist: Option<&ArtistRef>,
    release: &ArtistReleaseRef,
) -> Vec<Track> {
    let release_url = format!(
        "https://tracks.monochrome.st/releases/{}",
        release.release.id
    );
    value.get("tracks").and_then(Value::as_array).into_iter().flatten().filter_map(|raw| {
        let id = monochrome_id(raw, &["trackId", "id"])?;
        let title = raw.get("title")?.as_str()?.trim();
        if title.is_empty() { return None; }
        let duration = raw.get("duration").or_else(|| raw.get("durationMs")).and_then(Value::as_f64)
            .map(|duration| if duration > 1000.0 { duration / 1000.0 } else { duration })
            .filter(|duration| duration.is_finite() && *duration > 0.0 && *duration <= 86_400.0);
        // A direct track URL lets playback use the Monochrome audio through
        // the linked-candidate path; the release page is only a fallback.
        let track_url = monochrome_track_url(&id);
        let source_url = track_url.clone().unwrap_or_else(|| release_url.clone());
        let track_credits = monochrome_track_credits(raw, &source_url);
        let credits = if track_credits.is_empty() { release.credits.clone() } else { track_credits };
        let artist_text = credits.iter().map(|credit| credit.name.as_str()).collect::<Vec<_>>().join(", ");
        let album_artist = release.credits.iter().map(|credit| credit.name.as_str()).collect::<Vec<_>>().join(", ");
        let provider_id = format!("monochrome:{id}");
        let mut provenance = json!({"source":"Monochrome catalog","catalogProvider":"monochrome","providerId":id,"releaseId":release.release.id,"artistCredits":credits,"catalog":{"provider":"monochrome","providerId":release.release.id,"trackId":id,"artists":credits.iter().filter_map(|credit| credit.artist.as_ref().map(|artist| json!({"provider":artist.provider,"id":artist.id,"name":credit.name}))).collect::<Vec<_>>()},"catalogArtist":artist,"audioAvailability":"not asserted"});
        if track_url.is_some() {
            provenance["releaseUrl"] = json!(release_url);
        }
        Some(Track {
            id: format!("catalog:{provider_id}"), provider: "catalog".into(), provider_id, source_url,
            artist: artist_text,
            album_artist: (!album_artist.is_empty()).then_some(album_artist),
            title: title.into(), album: (!release.title.is_empty()).then(|| release.title.clone()), duration_seconds: duration,
            track_number: raw.get("trackNumber").or_else(|| raw.get("position")).and_then(Value::as_u64).map(|n| n.min(u32::MAX as u64) as u32),
            release_date: release.release_date.clone(), artwork_url: release.artwork_urls.first().cloned(),
            isrc: raw.get("isrc").and_then(Value::as_str).and_then(crate::recording_identity::normalize_isrc),
            provenance,
            ..Track::default()
        })
    }).collect()
}

fn valid_mbid(value: &str) -> bool {
    value.len() == 36
        && value
            .chars()
            .enumerate()
            .all(|(index, character)| match index {
                8 | 13 | 18 | 23 => character == '-',
                _ => character.is_ascii_hexdigit(),
            })
}

fn parse_discogs_artist(value: &Value) -> Option<ArtistSearchResult> {
    let id = value["id"].as_u64()?.to_string();
    let name = value["title"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            value["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
        })?
        .to_owned();
    Some(ArtistSearchResult {
        artist: ArtistRef {
            provider: "discogs".into(),
            id: id.clone(),
        },
        name,
        image_url: ["thumb", "cover_image"].iter().find_map(|field| {
            let url = Url::parse(value[*field].as_str()?).ok()?;
            (url.scheme() == "https"
                && url.host_str() == Some("i.discogs.com")
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none())
            .then(|| url.to_string())
        }),
        sort_name: None,
        name_aliases: Vec::new(),
        disambiguation: nonempty(value["profile"].as_str()).map(|s| s.chars().take(140).collect()),
        artist_type: None,
        country: None,
        begin_date: None,
        end_date: None,
        score: value["community"]["rating"]["average"].as_f64(),
        source_url: format!("https://www.discogs.com/artist/{id}"),
    })
}

fn trusted_entity_path(
    source_url: &str,
    host: &str,
    allowed_entities: &[&str],
    id: &str,
) -> Option<String> {
    let url = Url::parse(source_url).ok()?;
    if url.scheme() != "https"
        || url.host_str()? != host
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let segments = url.path_segments()?.collect::<Vec<_>>();
    if segments.len() != 2 || !allowed_entities.contains(&segments[0]) || segments[1] != id {
        return None;
    }
    Some(segments[0].to_owned())
}

pub fn trusted_musicbrainz_release_entity(source_url: &str, id: &str) -> Option<String> {
    trusted_entity_path(
        source_url,
        "musicbrainz.org",
        &["release", "release-group"],
        id,
    )
}

fn trusted_discogs_release_entity(source_url: &str, id: &str) -> Option<String> {
    trusted_entity_path(source_url, "www.discogs.com", &["release", "master"], id)
}

fn choose_representative_release(releases: &Value) -> Option<String> {
    let mut candidates = releases
        .as_array()?
        .iter()
        .filter_map(|release| {
            let id = release["id"].as_str()?.to_owned();
            valid_mbid(&id).then(|| {
                let official = release["status"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case("official"));
                let date = release["date"].as_str().unwrap_or("9999").to_owned();
                (official, date, id)
            })
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    candidates.into_iter().next().map(|(_, _, id)| id)
}

fn selected_artist_name_for_release(
    release: &ArtistReleaseRef,
    artist: &ArtistRef,
) -> Option<String> {
    // A guest's request must not put a name of its own on the provider's songs.
    if burrata_store::storage::is_guest_call() {
        return None;
    }
    if release
        .credits
        .iter()
        .any(|credit| is_various_artist(&credit.name))
    {
        return None;
    }
    release
        .credits
        .iter()
        .find(|credit| credit.artist.as_ref() == Some(artist))
        .map(|credit| credit.name.clone())
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            (artist.provider == "discogs")
                .then(|| release.credits.first().map(|credit| credit.name.clone()))
                .flatten()
        })
}

fn lidarr_supports_release_credits(credits: &[ArtistCredit]) -> bool {
    const VARIOUS_ARTISTS_MBID: &str = "89ad4ac3-39f7-470e-963a-56509c546377";
    let mut primary = credits.iter().filter(|credit| {
        credit.role.eq_ignore_ascii_case("artist")
            || credit.role.eq_ignore_ascii_case("artist credit")
    });
    let Some(first) = primary.next() else {
        return true;
    };
    primary.next().is_none()
        && !is_various_artist(&first.name)
        && !first.artist.as_ref().is_some_and(|artist| {
            artist.provider == "musicbrainz" && artist.id.eq_ignore_ascii_case(VARIOUS_ARTISTS_MBID)
        })
}

fn is_various_artist(name: &str) -> bool {
    let normalized = name.trim().to_ascii_lowercase();
    normalized == "various" || normalized == "various artists"
}

fn catalog_track_id(
    provider: &str,
    edition_id: &str,
    source_track_id: Option<&str>,
    medium: &str,
    position: &str,
    occurrence: u32,
) -> (String, String) {
    let stable_id = if let Some(source_track_id) = source_track_id.filter(|id| !id.is_empty()) {
        format!(
            "catalog:{provider}:{edition_id}:{medium}:{position}:{occurrence}:{source_track_id}"
        )
    } else {
        let material = format!("{provider}\0{edition_id}\0{medium}\0{position}\0{occurrence}");
        let digest = Sha256::digest(material.as_bytes());
        let hash = digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!("catalog:{provider}:{hash}")
    };
    // Storage requires every track ID to be exactly provider:provider_id.
    let provider_id = stable_id
        .strip_prefix("catalog:")
        .unwrap_or(&stable_id)
        .to_owned();
    (stable_id, provider_id)
}

pub fn mb_credit_name(credits: &Value) -> String {
    credits
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| {
                    item["artist"]["name"]
                        .as_str()
                        .filter(|name| !name.trim().is_empty())
                })?;
            Some(format!(
                "{}{}",
                name,
                item["joinphrase"].as_str().unwrap_or("")
            ))
        })
        .collect::<String>()
}

fn discogs_credit_values(
    values: &Value,
    source_url: &str,
    default_role: &str,
) -> Vec<ArtistCredit> {
    values
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())?
                .to_owned();
            let id = item["id"]
                .as_u64()
                .map(|id| id.to_string())
                .or_else(|| item["id"].as_str().map(str::to_owned));
            Some(ArtistCredit {
                name: name.clone(),
                artist: id
                    .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
                    .map(|id| ArtistRef {
                        provider: "discogs".into(),
                        id,
                    }),
                role: item["role"]
                    .as_str()
                    .filter(|role| !role.trim().is_empty())
                    .unwrap_or(default_role)
                    .to_owned(),
                credited_as: Some(name),
                join_phrase: item["join"].as_str().map(spaced_discogs_join),
                source_url: source_url.to_owned(),
            })
        })
        .collect()
}

/// Discogs sends the bare joining word ("Feat", "&", ",") without the spaces around it.
fn spaced_discogs_join(join: &str) -> String {
    match join.trim() {
        "" => String::new(),
        "," => ", ".into(),
        word => format!(" {word} "),
    }
}

fn format_discogs_credits(credits: &[ArtistCredit]) -> String {
    let main = credits.iter().filter(|credit| {
        credit.role.eq_ignore_ascii_case("artist")
            || credit.role.eq_ignore_ascii_case("main artist")
            || credit.role.eq_ignore_ascii_case("main")
    });
    let mut name = String::new();
    let mut join: Option<&str> = None;
    for credit in main {
        if !name.is_empty() {
            name.push_str(join.filter(|join| !join.is_empty()).unwrap_or(", "));
        }
        name.push_str(&credit.name);
        join = credit.join_phrase.as_deref();
    }
    name
}

fn discogs_duration(value: Option<&str>) -> Option<f64> {
    let parts = value?
        .split(':')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    if parts[1] >= 60 || (parts.len() == 3 && parts[2] >= 60) {
        return None;
    }
    Some(match parts.as_slice() {
        [minutes, seconds] => (*minutes * 60 + *seconds) as f64,
        [hours, minutes, seconds] => (*hours * 3600 + *minutes * 60 + *seconds) as f64,
        _ => return None,
    })
}

fn musicbrainz_album_track_count(data: &Value) -> Option<usize> {
    let mut total = 0usize;
    for medium in data.get("media")?.as_array()? {
        let tracks = medium.get("tracks")?.as_array()?;
        if medium
            .get("track-offset")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            != 0
        {
            return None;
        }
        let count = match medium.get("track-count") {
            Some(count) => usize::try_from(count.as_u64()?).ok()?,
            None => tracks.len(),
        };
        total = total.checked_add(count)?;
    }
    Some(total)
}

fn discogs_album_track_count(data: &Value) -> Option<usize> {
    let rows = data.get("tracklist")?.as_array()?;
    let mut total = 0;
    visit_discogs_track_rows(rows, &mut Vec::new(), &mut |row, _| {
        if row["type_"].as_str() != Some("heading") {
            total += 1;
        }
    });
    Some(total)
}

fn visit_discogs_track_rows<'a>(
    rows: &'a [Value],
    parents: &mut Vec<&'a Value>,
    visit: &mut impl FnMut(&'a Value, &[&'a Value]),
) {
    for row in rows {
        let children = row["sub_tracks"].as_array().filter(|rows| !rows.is_empty());
        if let Some(children) = children.filter(|_| row["type_"].as_str() != Some("heading")) {
            parents.push(row);
            visit_discogs_track_rows(children, parents, visit);
            parents.pop();
        } else {
            visit(row, parents);
        }
    }
}

pub fn mark_library_album_snapshot(mut tracks: Vec<Track>, expected: Option<usize>) -> Vec<Track> {
    let complete = expected == Some(tracks.len()) && !tracks.is_empty();
    for track in &mut tracks {
        if !track.provenance.is_object() {
            track.provenance = json!({});
        }
        track.provenance["libraryAlbumSnapshot"] = json!({"complete":complete,"total":expected});
    }
    tracks
}

pub fn parse_musicbrainz_release_tracks(
    data: &Value,
    edition_id: &str,
    requested_source_url: &str,
    representative: bool,
    selected_artist_name: Option<&str>,
) -> Vec<Track> {
    let release_url = format!("https://musicbrainz.org/release/{edition_id}");
    let release_artist_credits = &data["artist-credit"];
    let release_artist = mb_credit_name(release_artist_credits);
    let release_date = data["date"].as_str().map(str::to_owned);
    let label_info = data["label-info"]
        .as_array()
        .and_then(|values| values.first());
    let label = label_info
        .and_then(|value| value["label"]["name"].as_str())
        .map(str::to_owned);
    let catalog_number = label_info
        .and_then(|value| value["catalog-number"].as_str())
        .map(str::to_owned);
    let album = data["title"].as_str().unwrap_or_default().to_owned();
    let artwork_url = musicbrainz_artwork_urls(data, "release", edition_id)
        .into_iter()
        .next()
        .unwrap_or_else(|| format!("https://coverartarchive.org/release/{edition_id}/front-250"));
    let mut ordered = Vec::new();
    let disc_total = data["media"]
        .as_array()
        .and_then(|media| u32::try_from(media.len()).ok())
        .filter(|total| *total > 0);
    for (medium_index, medium) in data["media"].as_array().into_iter().flatten().enumerate() {
        let track_total = medium["track-count"]
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
            .or_else(|| {
                medium["tracks"]
                    .as_array()
                    .and_then(|tracks| u32::try_from(tracks.len()).ok())
            })
            .filter(|total| *total > 0);
        let medium_position = medium["position"]
            .as_u64()
            .and_then(|position| u32::try_from(position).ok())
            .unwrap_or((medium_index + 1) as u32);
        for (track_index, track) in medium["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let recording = &track["recording"];
            let title = track["title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .or_else(|| {
                    recording["title"]
                        .as_str()
                        .filter(|title| !title.trim().is_empty())
                });
            let Some(title) = title.filter(|title| !title.trim().is_empty()) else {
                continue;
            };
            let position = track["number"]
                .as_str()
                .filter(|position| !position.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    track["position"]
                        .as_u64()
                        .map(|position| position.to_string())
                })
                .unwrap_or_else(|| (track_index + 1).to_string());
            let numeric_position = track["position"]
                .as_u64()
                .unwrap_or((track_index + 1) as u64);
            let source_track_number = track["position"]
                .as_u64()
                .or_else(|| {
                    track["number"]
                        .as_str()
                        .and_then(|number| number.parse::<u64>().ok())
                })
                .and_then(|number| u32::try_from(number).ok())
                .filter(|number| *number > 0);
            let source_disc_number = medium["position"]
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .filter(|number| *number > 0);
            let recording_credits =
                parse_musicbrainz_credits(&recording["artist-credit"], &release_url);
            let track_credits = parse_musicbrainz_credits(&track["artist-credit"], &release_url);
            let work = musicbrainz_work_context(recording, title);
            let relations = musicbrainz_recording_relations(recording);
            let composers = work["composers"].as_array();
            let composer_only_track_credit = work["classical"] == true
                && recording_credits.is_empty()
                && !track_credits.is_empty()
                && composers.is_some_and(|composers| {
                    track_credits.iter().all(|credit| {
                        composers.iter().any(|composer| {
                            credit
                                .artist
                                .as_ref()
                                .is_some_and(|artist| composer["id"] == artist.id)
                        })
                    })
                });
            let credits = if !recording_credits.is_empty() {
                recording_credits.clone()
            } else if composer_only_track_credit {
                relations
                    .iter()
                    .filter_map(|relation| {
                        if !matches!(
                            relation["type"].as_str(),
                            Some("performer" | "vocal" | "instrument" | "orchestra")
                        ) {
                            return None;
                        }
                        let artist = &relation["artist"];
                        Some(ArtistCredit {
                            name: artist["name"].as_str()?.to_owned(),
                            artist: Some(ArtistRef {
                                provider: "musicbrainz".into(),
                                id: artist["id"].as_str()?.to_owned(),
                            }),
                            role: "performer".into(),
                            credited_as: None,
                            join_phrase: None,
                            source_url: release_url.clone(),
                        })
                    })
                    .fold(Vec::<ArtistCredit>::new(), |mut credits, credit| {
                        if !credits
                            .iter()
                            .any(|existing| existing.artist == credit.artist)
                        {
                            credits.push(credit);
                        }
                        credits
                    })
            } else if !track_credits.is_empty() {
                track_credits.clone()
            } else {
                parse_musicbrainz_credits(release_artist_credits, &release_url)
            };
            let track_artist_credits = if !recording_credits.is_empty() {
                &recording["artist-credit"]
            } else if !track_credits.is_empty() {
                &track["artist-credit"]
            } else {
                release_artist_credits
            };
            let track_artist_name = mb_credit_name(track_artist_credits);
            let album_artist_is_various = is_various_artist(&release_artist);
            let artist_name = if composer_only_track_credit {
                credits
                    .iter()
                    .map(|credit| credit.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            } else if !track_artist_name.trim().is_empty() {
                track_artist_name
            } else if !release_artist.trim().is_empty() && !album_artist_is_various {
                release_artist.clone()
            } else if album_artist_is_various {
                release_artist.clone()
            } else {
                selected_artist_name.unwrap_or("Unknown artist").to_owned()
            };
            let recording_id = recording["id"]
                .as_str()
                .filter(|id| valid_mbid(id))
                .map(str::to_owned);
            let track_id = track["id"]
                .as_str()
                .filter(|id| valid_mbid(id))
                .map(str::to_owned);
            let reference_id = recording_id.clone().or(track_id);
            let source_track_guid = track["id"].as_str().map(str::to_owned);
            let duration_ms = recording["length"]
                .as_u64()
                .or_else(|| track["length"].as_u64());
            let isrc = recording["isrcs"].as_array().and_then(|values| {
                let codes = values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(crate::recording_identity::normalize_isrc)
                    .collect::<std::collections::BTreeSet<_>>();
                (codes.len() == 1).then(|| codes.into_iter().next().unwrap())
            });
            ordered.push((
                medium_position,
                numeric_position,
                medium_index * 100_000 + track_index,
                title.to_owned(),
                position,
                credits,
                track_credits,
                artist_name,
                reference_id,
                source_track_guid,
                duration_ms,
                isrc,
                source_track_number,
                source_disc_number,
                track_total,
                track["position"].as_u64(),
                medium["position"].as_u64(),
                relations,
                work,
            ));
        }
    }
    ordered.sort_by_key(|row| (row.0, row.1, row.2));
    let mut occurrences = std::collections::HashMap::<(u32, String), u32>::new();
    ordered.into_iter().map(|(medium, _, _, title, position, credits, track_credits, artist, reference_id, source_track_guid, duration_ms, isrc, track_number, disc_number, track_total, source_track_position, source_medium_position, relations, work)| {
        let key = (medium, position.clone());
        let occurrence = occurrences.entry(key).and_modify(|value| *value += 1).or_insert(1);
        let (id, provider_id) = catalog_track_id("musicbrainz", edition_id, reference_id.as_deref(), &medium.to_string(), &position, *occurrence);
        Track {
            id, provider: "catalog".into(), provider_id, source_url: release_url.clone(),
            artist, title, album: Some(album.clone()), album_artist: (!release_artist.trim().is_empty()).then(|| release_artist.clone()), label: label.clone(), catalog_number: catalog_number.clone(),
            duration_seconds: duration_ms.map(|duration| duration as f64 / 1000.0),
            track_number,
            disc_number,
            track_total,
            disc_total,
            release_date: release_date.clone(), isrc,
            artwork_url: Some(artwork_url.clone()),
            provenance: json!({"sourceKind":"catalog", "catalogProvider":"musicbrainz", "sourceUrl":release_url,
                "requestedReleaseSourceUrl":requested_source_url, "releaseId":edition_id,
                "releaseGroupId":data["release-group"]["id"],
                "musicbrainzReleaseGroupId":data["release-group"]["id"],
                "artworkAlternates":musicbrainz_artwork_urls(data, "release", edition_id),
                "mediumPosition":medium, "trackPosition":position, "occurrence":occurrence,
                "trackPositionOrdinal":source_track_position, "sourceMediumPosition":source_medium_position,
                "recordingId":reference_id, "trackGuid":source_track_guid, "artistCredits":credits,
                "releaseTrackArtistCredits":track_credits,
                "recordingRelations":relations, "classicalWork":work, "representativeEdition":representative}),
            ..Track::default()
        }
    }).collect()
}

pub fn parse_discogs_release_tracks(
    data: &Value,
    edition_id: &str,
    requested_source_url: &str,
    representative: bool,
    selected_artist_name: Option<&str>,
) -> Vec<Track> {
    let release_url = format!("https://www.discogs.com/release/{edition_id}");
    let album = data["title"].as_str().unwrap_or_default().to_owned();
    let artwork_url = data["images"]
        .as_array()
        .and_then(|images| images.first())
        .and_then(|image| image["uri"].as_str().or(image["uri150"].as_str()))
        .and_then(secure_url);
    let release_credits = discogs_credit_values(&data["artists"], &release_url, "Artist");
    let release_artist = format_discogs_credits(&release_credits);
    let release_date = data["released"]
        .as_str()
        .filter(|date| !date.is_empty())
        .map(str::to_owned)
        .or_else(|| data["released_formatted"].as_str().map(str::to_owned))
        .or_else(|| data["year"].as_u64().map(|year| year.to_string()));
    let label_info = data["labels"].as_array().and_then(|values| values.first());
    let label = label_info
        .and_then(|value| value["name"].as_str())
        .map(str::to_owned);
    let catalog_number = label_info
        .and_then(|value| value["catno"].as_str())
        .map(str::to_owned);
    let mut medium = 1u32;
    let mut occurrences = std::collections::HashMap::<(u32, String), u32>::new();
    let mut tracks = Vec::new();
    let Some(rows) = data["tracklist"].as_array() else {
        return tracks;
    };
    let mut row_position = 0;
    visit_discogs_track_rows(rows, &mut Vec::new(), &mut |value, parents| {
        row_position += 1;
        if value["type_"].as_str() == Some("heading") {
            medium = medium.saturating_add(1);
            return;
        }
        let Some(title) = value["title"]
            .as_str()
            .filter(|title| !title.trim().is_empty())
        else {
            return;
        };
        let position = value["position"]
            .as_str()
            .filter(|position| !position.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| row_position.to_string());
        let key = (medium, position.clone());
        let occurrence = occurrences
            .entry(key)
            .and_modify(|value| *value += 1)
            .or_insert(1);
        let track_credits = discogs_credit_values(&value["artists"], &release_url, "Artist");
        let track_artist = format_discogs_credits(&track_credits);
        let (artist, mut credits) = if track_artist.trim().is_empty() {
            let inherited = parents.iter().rev().find_map(|parent| {
                let credits = discogs_credit_values(&parent["artists"], &release_url, "Artist");
                let artist = format_discogs_credits(&credits);
                (!artist.trim().is_empty() && !is_various_artist(&artist))
                    .then_some((artist, credits))
            });
            let (artist, mut credits) = inherited.unwrap_or_else(|| {
                let artist = if release_artist.trim().is_empty() {
                    selected_artist_name.unwrap_or("Unknown artist").to_owned()
                } else {
                    release_artist.clone()
                };
                (artist, release_credits.clone())
            });
            credits.extend(track_credits);
            (artist, credits)
        } else {
            (track_artist, track_credits)
        };
        credits.extend(discogs_credit_values(
            &value["extraartists"],
            &release_url,
            "Contributor",
        ));
        let parent_title = parents.iter().rev().find_map(|parent| {
            parent["title"]
                .as_str()
                .map(str::trim)
                .filter(|title| !title.is_empty())
        });
        let reference_id = value["id"]
            .as_u64()
            .map(|id| id.to_string())
            .or_else(|| value["id"].as_str().map(str::to_owned));
        let (id, provider_id) = catalog_track_id(
            "discogs",
            edition_id,
            reference_id.as_deref(),
            &medium.to_string(),
            &position,
            *occurrence,
        );
        tracks.push(Track {
            id, provider: "catalog".into(), provider_id, source_url: release_url.clone(),
            artist, title: title.to_owned(), album: Some(album.clone()), label: label.clone(), catalog_number: catalog_number.clone(),
            duration_seconds: discogs_duration(value["duration"].as_str()), release_date: release_date.clone(),
            artwork_url: artwork_url.clone(),
            provenance: json!({"sourceKind":"catalog", "catalogProvider":"discogs", "sourceUrl":release_url,
                "requestedReleaseSourceUrl":requested_source_url, "releaseId":edition_id,
                "releaseGroupId":data["release-group"]["id"],
                "mediumPosition":medium, "trackPosition":position, "occurrence":occurrence,
                "trackId":reference_id, "parentTitle":parent_title, "artistCredits":credits, "representativeEdition":representative}),
            ..Track::default()
        });
    });
    tracks
}

pub fn musicbrainz_artwork_urls(value: &Value, entity: &str, id: &str) -> Vec<String> {
    let mut urls = Vec::new();
    if !valid_crosswalk_mbid(id) {
        return urls;
    }
    let group = if entity == "release-group" {
        Some(id)
    } else {
        value["release-group"]["id"]
            .as_str()
            .filter(|id| valid_crosswalk_mbid(id))
    };
    if entity == "release" && value["cover-art-archive"]["front"] != false {
        urls.push(format!(
            "https://coverartarchive.org/release/{id}/front-250"
        ));
    }
    if entity == "release-group" {
        if let Some(cover) = value["lidarr-cover"].as_str().and_then(secure_url) {
            urls.push(cover);
        }
    }
    if let Some(group) = group {
        urls.push(format!(
            "https://coverartarchive.org/release-group/{group}/front-250"
        ));
    }
    if urls.is_empty() && entity == "release" {
        urls.push(format!(
            "https://coverartarchive.org/release/{id}/front-250"
        ));
    }
    urls
}

fn parse_musicbrainz_release_group(value: &Value) -> Option<ArtistReleaseRef> {
    let id = value["id"].as_str()?.to_owned();
    let title = value["title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())?
        .to_owned();
    let source_url = format!("https://musicbrainz.org/release-group/{id}");
    let release_date = value["first-release-date"].as_str().map(str::to_owned);
    let credits = parse_musicbrainz_credits(&value["artist-credit"], &source_url);
    Some(ArtistReleaseRef {
        identity_links: catalog_release_relation_urls(value),
        artwork_urls: musicbrainz_artwork_urls(value, "release-group", &id),
        release: ArtistRef {
            provider: "musicbrainz".into(),
            id,
        },
        title,
        year: release_date.as_deref().and_then(year_from_date),
        release_date,
        country: None,
        label: None,
        catalog_number: None,
        format: None,
        primary_type: value["primary-type"].as_str().map(str::to_owned),
        secondary_types: string_array(&value["secondary-types"]),
        track_count: None,
        tracks: Vec::new(),
        source_url,
        credits,
    })
}

fn parse_musicbrainz_release_page(
    data: &Value,
    offset: u32,
    artist: &ArtistRef,
) -> (Vec<ArtistReleaseRef>, bool, u32, bool) {
    let rows = data["releases"].as_array();
    let raw_len = rows.map_or(0, Vec::len) as u32;
    let count = data["release-count"]
        .as_u64()
        .or_else(|| data["count"].as_u64())
        .and_then(|count| u32::try_from(count).ok());
    let releases = rows
        .into_iter()
        .flatten()
        .filter_map(|row| parse_musicbrainz_release(row, artist))
        .collect::<Vec<_>>();
    let unique = releases
        .iter()
        .map(|release| &release.release.id)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let end = offset.checked_add(raw_len);
    let partial = rows.is_none()
        || count.is_none()
        || releases.len() != raw_len as usize
        || unique != releases.len()
        || end
            .zip(count)
            .is_none_or(|(end, count)| end > count || raw_len == 0 && end < count);
    let more = raw_len > 0 && end.zip(count).is_some_and(|(end, count)| end < count);
    (releases, more, raw_len, partial)
}

pub fn parse_musicbrainz_release(value: &Value, artist: &ArtistRef) -> Option<ArtistReleaseRef> {
    let id = value["id"].as_str()?.to_owned();
    let title = value["title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())?
        .to_owned();
    let release_date = value["date"].as_str().map(str::to_owned);
    let credits = parse_musicbrainz_credits(
        &value["artist-credit"],
        &format!("https://musicbrainz.org/release/{id}"),
    );
    let labels = value["label-info"]
        .as_array()
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let label = labels
        .iter()
        .find_map(|item| item["label"]["name"].as_str())
        .map(str::to_owned);
    let catalog_number = labels
        .iter()
        .find_map(|item| item["catalog-number"].as_str())
        .map(str::to_owned);
    let media = value["media"]
        .as_array()
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let track_count = media
        .iter()
        .try_fold(0u64, |total, item| {
            total.checked_add(item["track-count"].as_u64()?)
        })
        .filter(|total| !media.is_empty() && *total > 0)
        .and_then(|total| u32::try_from(total).ok());
    let format = media
        .iter()
        .filter_map(|item| item["format"].as_str())
        .next()
        .map(str::to_owned);
    let tracks = media
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().into_iter().flatten())
        .filter_map(|track| {
            Some(ArtistReleaseTrack {
                position: track["position"].as_str().map(str::to_owned),
                title: track["title"].as_str()?.to_owned(),
                source_url: format!("https://musicbrainz.org/release/{id}"),
            })
        })
        .collect();
    let _ = artist;
    Some(ArtistReleaseRef {
        identity_links: Vec::new(),
        artwork_urls: musicbrainz_artwork_urls(value, "release", &id),
        release: ArtistRef {
            provider: "musicbrainz".into(),
            id: id.clone(),
        },
        title,
        year: release_date.as_deref().and_then(year_from_date),
        release_date,
        country: value["country"].as_str().map(str::to_owned),
        label,
        catalog_number,
        format,
        secondary_types: string_array(&value["release-group"]["secondary-types"]),
        primary_type: value["release-group"]["primary-type"]
            .as_str()
            .map(str::to_owned),
        track_count,
        tracks,
        source_url: format!("https://musicbrainz.org/release/{id}"),
        credits,
    })
}

fn discogs_main_artist_release(value: &Value, artist_id: &str) -> bool {
    let main_credit = value["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|artist| {
            let matches = artist["id"].as_str() == Some(artist_id)
                || artist["id"]
                    .as_u64()
                    .is_some_and(|id| id.to_string() == artist_id);
            matches
                && artist["role"]
                    .as_str()
                    .is_none_or(|role| role.eq_ignore_ascii_case("Main"))
        });
    let role = value["role"].as_str().unwrap_or_default();
    let various = value["artist"].as_str().is_some_and(|name| {
        name.eq_ignore_ascii_case("Various") || name.eq_ignore_ascii_case("Various Artists")
    });
    main_credit || (role.eq_ignore_ascii_case("Main") && !various)
}

pub fn parse_discogs_release(value: &Value) -> Option<ArtistReleaseRef> {
    let raw_id = value["id"].as_u64()?.to_string();
    let entity = value["type"].as_str().unwrap_or("release");
    let entity = if entity == "master" {
        "master"
    } else {
        "release"
    };
    let id = raw_id.clone();
    let title = value["title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())?
        .to_owned();
    let role = value["role"].as_str().unwrap_or("artist credit").to_owned();
    let credited_as = value["artist"].as_str().map(str::to_owned);
    let format = value["format"].as_str().map(str::to_owned).or_else(|| {
        let formats = string_array(&value["format"]);
        (!formats.is_empty()).then(|| formats.into_iter().take(5).collect::<Vec<_>>().join(", "))
    });
    let primary_type = format.as_deref().and_then(|format| {
        let words: Vec<_> = format.split(',').map(str::trim).collect();
        if words.iter().any(|word| word.eq_ignore_ascii_case("Album")) {
            Some("Album".into())
        } else if words.iter().any(|word| word.eq_ignore_ascii_case("EP")) {
            Some("EP".into())
        } else if words.iter().any(|word| word.eq_ignore_ascii_case("Single")) {
            Some("Single".into())
        } else {
            None
        }
    });
    let source_url = format!("https://www.discogs.com/{entity}/{raw_id}");
    let main_credits = discogs_credit_values(&value["artists"], &source_url, "Main");
    let credits = if main_credits.is_empty() {
        vec![ArtistCredit {
            name: credited_as.clone().unwrap_or_default(),
            artist: None,
            role,
            credited_as,
            join_phrase: None,
            source_url: source_url.clone(),
        }]
    } else {
        main_credits
    };
    Some(ArtistReleaseRef {
        identity_links: Vec::new(),
        artwork_urls: value["cover_image"]
            .as_str()
            .and_then(secure_url)
            .into_iter()
            .collect(),
        release: ArtistRef {
            provider: "discogs".into(),
            id: id.clone(),
        },
        title,
        year: value["year"]
            .as_u64()
            .and_then(|year| u32::try_from(year).ok())
            .or_else(|| value["year"].as_str()?.parse().ok())
            .filter(|year| *year > 0),
        release_date: None,
        country: value["country"].as_str().map(str::to_owned),
        label: value["label"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| string_array(&value["label"]).into_iter().next()),
        catalog_number: value["catno"].as_str().map(str::to_owned),
        format,
        primary_type,
        secondary_types: Vec::new(),
        track_count: None,
        tracks: Vec::new(),
        source_url,
        credits,
    })
}

fn musicbrainz_relation_rows(value: &Value) -> impl Iterator<Item = &Value> {
    value["relations"].as_array().into_iter().flatten().take(64)
}

fn musicbrainz_relation_artist(relation: &Value) -> Option<Value> {
    let artist = &relation["artist"];
    let id = artist["id"].as_str().filter(|id| valid_mbid(id))?;
    let name = artist["name"].as_str()?.trim();
    if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
        return None;
    }
    Some(json!({"id": id, "name": name}))
}

fn musicbrainz_recording_relations(recording: &Value) -> Vec<Value> {
    musicbrainz_relation_rows(recording)
        .filter_map(|relation| {
            let role = match relation["type"].as_str()? {
                "performing orchestra" => "orchestra",
                other => other,
            };
            if role == "performance" {
                let id = relation["work"]["id"]
                    .as_str()
                    .filter(|id| valid_mbid(id))?;
                return Some(json!({"type": role, "work": {"id": id}}));
            }
            if !matches!(
                role,
                "composer" | "conductor" | "orchestra" | "instrument" | "vocal" | "performer"
            ) {
                return None;
            }
            let artist = musicbrainz_relation_artist(relation)?;
            Some(json!({"type": role, "artist": artist}))
        })
        .collect()
}

fn supported_work_catalogue(value: &str) -> bool {
    let Some((prefix, number)) = value.split_once(' ') else {
        return false;
    };
    matches!(
        prefix,
        "bwv" | "rv" | "hwv" | "buxwv" | "mwv" | "twv" | "swv"
    ) && (1..=12).contains(&number.len())
        && number.bytes().any(|byte| byte.is_ascii_digit())
        && number.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn exact_classical_work_title(work: &Value, requested: &str, catalogue: Option<&str>) -> bool {
    let Some(title) = work["title"].as_str() else {
        return false;
    };
    let fold = crate::recording_identity::search_fold;
    let folded = fold(title);
    if !folded.is_empty() && folded == fold(requested) {
        return true;
    }
    catalogue.is_some_and(|catalogue| {
        let tokens: Vec<_> = folded.split_whitespace().collect();
        let wanted: Vec<_> = catalogue.split_whitespace().collect();
        !wanted.is_empty()
            && tokens
                .windows(wanted.len())
                .any(|window| window == wanted.as_slice())
    })
}

fn classical_work_candidates<'a>(
    page: &'a Value,
    title: &str,
    catalogue: Option<&str>,
) -> Option<Vec<&'a str>> {
    let rows = page["works"].as_array()?;
    if rows.len() > 12 || page["count"].as_u64()? != rows.len() as u64 {
        return None;
    }
    let mut matches = rows
        .iter()
        .filter(|row| exact_classical_work_title(row, title, None))
        .collect::<Vec<_>>();
    if matches.is_empty() {
        matches.extend(
            rows.iter()
                .filter(|row| exact_classical_work_title(row, title, catalogue)),
        );
    }
    let ids = matches
        .into_iter()
        .map(|row| row["id"].as_str().filter(|id| valid_mbid(id)))
        .collect::<Option<std::collections::BTreeSet<_>>>()?;
    (1..=3)
        .contains(&ids.len())
        .then(|| ids.into_iter().collect())
}

fn classical_work_composer_relation(work: &Value) -> Option<&Value> {
    let relations = work["relations"].as_array()?;
    if relations.len() > 128 {
        return None;
    }
    let mut composers = relations
        .iter()
        .filter(|relation| relation["type"] == "composer");
    let relation = composers.next()?;
    if composers.next().is_some() || relation["target-type"] != "artist" {
        return None;
    }
    Some(&relation["artist"])
}

fn classical_credit_matches(artist: &Value, composer: &str) -> bool {
    let fold = crate::recording_identity::search_fold;
    let wanted = fold(composer);
    !wanted.is_empty()
        && ["name", "sort-name"].into_iter().any(|key| {
            artist[key]
                .as_str()
                .is_some_and(|name| fold(name) == wanted)
        })
}

fn musicbrainz_work_context(recording: &Value, recording_title: &str) -> Value {
    let mut works = musicbrainz_relation_rows(recording).filter(|relation| {
        relation["type"] == "performance"
            && relation["target-type"]
                .as_str()
                .is_none_or(|kind| kind == "work")
    });
    let Some(performance) = works.next().filter(|_| works.next().is_none()) else {
        return Value::Null;
    };
    let work = &performance["work"];
    let Some(work_id) = work["id"].as_str().filter(|id| valid_mbid(id)) else {
        return Value::Null;
    };
    let bounded_title = |candidate: &Value| {
        candidate["title"]
            .as_str()
            .map(str::trim)
            .filter(|title| {
                !title.is_empty() && title.len() <= 512 && !title.chars().any(char::is_control)
            })
            .map(str::to_owned)
    };
    let mut parents = musicbrainz_relation_rows(work)
        .filter(|relation| relation["type"] == "parts" && relation["direction"] == "backward");
    let parent_relation = parents.next().filter(|relation| {
        parents.next().is_none()
            && relation["work"]["id"].as_str().is_some_and(valid_mbid)
            && bounded_title(&relation["work"]).is_some()
    });
    let parent = parent_relation.map(|relation| &relation["work"]);
    let composers = musicbrainz_relation_rows(work)
        .chain(parent.into_iter().flat_map(musicbrainz_relation_rows))
        .filter(|relation| relation["type"] == "composer")
        .filter_map(musicbrainz_relation_artist)
        .fold(Vec::<Value>::new(), |mut credits, credit| {
            if credits.len() < 16
                && !credits
                    .iter()
                    .any(|existing| existing["id"] == credit["id"])
            {
                credits.push(credit);
            }
            credits
        });
    let work_title = parent
        .and_then(bounded_title)
        .or_else(|| bounded_title(work));
    let movement = parent.and_then(bounded_title).and_then(|parent_title| {
        let fold = crate::recording_identity::search_fold;
        let parent_key = fold(&parent_title);
        recording_title.match_indices(':').find_map(|(end, _)| {
            let prefix = &recording_title[..end];
            let suffix = recording_title[end + 1..].trim();
            let title_matches = fold(prefix) == parent_key
                || prefix
                    .split_once(':')
                    .is_some_and(|(_, prefix)| fold(prefix) == parent_key);
            (title_matches && !suffix.is_empty()).then(|| suffix.to_owned())
        })
    });
    let classical = [work, parent.unwrap_or(work)].iter().any(|work| {
        matches!(
            work["type"].as_str(),
            Some(
                "Aria"
                    | "Cantata"
                    | "Concerto"
                    | "Mass"
                    | "Opera"
                    | "Oratorio"
                    | "Partita"
                    | "Sonata"
                    | "Suite"
                    | "Symphony"
                    | "Movement"
            )
        )
    }) || musicbrainz_relation_rows(recording).any(|relation| {
        matches!(
            relation["type"].as_str(),
            Some("performing orchestra" | "orchestra" | "conductor")
        )
    });
    let parent_id = parent.and_then(|parent| parent["id"].as_str());
    let part_number = parent_relation
        .and_then(|relation| relation["ordering-key"].as_u64())
        .filter(|position| (1..=512).contains(position));
    let location_id = |target: &str| {
        if recording["relations"]
            .as_array()
            .is_some_and(|rows| rows.len() > 64)
        {
            return None;
        }
        let mut matches = musicbrainz_relation_rows(recording).filter(|relation| {
            relation["target-type"] == target && relation["type"] == "recorded at"
        });
        let relation = matches.next().filter(|_| matches.next().is_none())?;
        relation[target]["id"]
            .as_str()
            .filter(|id| valid_mbid(id))
            .map(str::to_owned)
    };
    let performance_date = performance["begin"].as_str().filter(|date| {
        date.len() == 10
            && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
            && performance["end"].as_str().is_none_or(|end| end == *date)
    });
    json!({"id": work_id, "parentId": parent_id, "partNumber": part_number,
        "title": work_title, "movement": movement, "composers": composers, "classical": classical,
        "performanceEventId": location_id("event"), "performancePlaceId": location_id("place"),
        "performanceDate": performance_date})
}

fn parse_musicbrainz_recording(value: &Value, _artist: &ArtistRef) -> Option<Track> {
    let id = value["id"].as_str()?.to_owned();
    let title = value["title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())?
        .to_owned();
    let source_url = format!("https://musicbrainz.org/recording/{id}");
    let credits = parse_musicbrainz_credits(&value["artist-credit"], &source_url);
    let artist = credits
        .iter()
        .map(|credit| {
            format!(
                "{}{}",
                credit.name,
                credit.join_phrase.as_deref().unwrap_or("")
            )
        })
        .collect::<String>();
    let isrc = value["isrcs"].as_array().and_then(|values| {
        let codes = values
            .iter()
            .filter_map(Value::as_str)
            .filter_map(crate::recording_identity::normalize_isrc)
            .collect::<std::collections::BTreeSet<_>>();
        (codes.len() == 1).then(|| codes.into_iter().next().unwrap())
    });
    let release_date = value["first-release-date"].as_str().map(str::to_owned);
    let duration_seconds = value["length"]
        .as_f64()
        .map(|length_ms| length_ms / 1000.0)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    let tags = named_items(&value["genres"]);
    let tag_list = if tags.is_empty() {
        named_items(&value["tags"])
    } else {
        tags
    };
    let work = musicbrainz_work_context(value, &title);
    Some(Track {
        id: format!("musicbrainz:{id}"),
        provider: "musicbrainz".into(),
        provider_id: id.clone(),
        source_url: source_url.clone(),
        artist,
        title,
        duration_seconds,
        release_date: release_date.clone(),
        genre: tag_list.first().cloned(),
        isrc,
        provenance: json!({
            "source": "MusicBrainz recording",
            "provider": "musicbrainz",
            "providerId": id,
            "sourceUrl": source_url,
            "artistCredits": credits,
            "recordingId": id,
            "recordingRelations": value["relations"],
            "classicalWork": work,
            "recordingIsrcs": value["isrcs"],
            "recordingFirstReleaseDate": release_date,
            "dateMeaning": "Recording first release date; not the date this result was uploaded or searched",
            "mixVersion": "unknown; no version inferred from artist or release text"
        }),
        ..Track::default()
    })
}

fn chapter_suggestion(chapter: &Chapter, recordings: &[Value]) -> (Option<Box<Track>>, String) {
    let Some((artist, title)) = chapter.title.split_once(" - ") else {
        return (None, "unverified_label".into());
    };
    let (artist, title) = (artist.trim(), title.trim());
    if artist.is_empty() || title.is_empty() {
        return (None, "unverified_label".into());
    }
    let expected_duration = chapter.end_seconds - chapter.start_seconds;
    let matches = recordings
        .iter()
        .filter_map(|recording| {
            let mut track = parse_musicbrainz_recording(
                recording,
                &ArtistRef {
                    provider: "musicbrainz".into(),
                    id: String::new(),
                },
            )?;
            if matching::normalize(&track.artist) != matching::normalize(artist)
                || matching::normalize(&track.title) != matching::normalize(title)
            {
                return None;
            }
            let duration = recording["length"].as_f64().map(|ms| ms / 1000.0);
            if duration.is_some_and(|duration| {
                (duration - expected_duration).abs() > (expected_duration * 0.03).max(10.0)
            }) {
                return None;
            }
            track.duration_seconds = duration;
            // Recording ISRC identifies the full recording, never this excerpt.
            track.isrc = None;
            Some(track)
        })
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [track] => (
            Some(Box::new(track.clone())),
            "exact_unique_catalog_match".into(),
        ),
        [] => (None, "no_exact_catalog_match".into()),
        _ => (None, "ambiguous_catalog_matches".into()),
    }
}

pub fn parse_musicbrainz_credits(value: &Value, source_url: &str) -> Vec<ArtistCredit> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let artist = item["artist"].as_object();
            let name = item["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| {
                    artist?
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                })?
                .to_owned();
            let artist_ref = artist
                .and_then(|artist| artist.get("id"))
                .and_then(Value::as_str)
                .filter(|id| valid_mbid(id))
                .map(|id| ArtistRef {
                    provider: "musicbrainz".into(),
                    id: id.to_owned(),
                });
            Some(ArtistCredit {
                name,
                artist: artist_ref,
                role: "artist credit".into(),
                credited_as: nonempty(item["name"].as_str()),
                join_phrase: item["joinphrase"].as_str().map(str::to_owned),
                source_url: source_url.to_owned(),
            })
        })
        .collect()
}

fn lastfm_image(images: &Value) -> Option<String> {
    images.as_array()?.iter().rev().find_map(|image| {
        let url = image["#text"].as_str()?;
        // Last.fm returns this stock star when an image is unavailable.
        if url.contains("2a96cbd8b46e442fc41c2b86b821562f") {
            return None;
        }
        secure_url(url)
    })
}

fn parse_lastfm_tracks(value: &Value, artist_name: &str, artist: &ArtistRef) -> Vec<Track> {
    value["toptracks"]["track"].as_array().into_iter().flatten().filter_map(|item| {
        let title = item["name"].as_str().filter(|title| !title.trim().is_empty())?.to_owned();
        let url = item["url"].as_str().and_then(secure_url).unwrap_or_else(|| format!("https://www.last.fm/music/{}/_/{}", url_component(artist_name), url_component(&title)));
        let mut provenance = json!({"source":"Last.fm top tracks", "provider":"lastfm", "artistRef":artist, "sourceUrl":url});
        // Last.fm reports the count as a string of digits.
        if let Some(count) = item["playcount"].as_str().and_then(|text| text.trim().parse::<u64>().ok()).or_else(|| item["playcount"].as_u64()).filter(|count| *count <= burrata_core::play_count::MAX_PLAY_COUNT) {
            burrata_core::play_count::set_play_count(&mut provenance, count, "lastfm");
        }
        Some(Track {
            id: format!("lastfm:{}:{}", artist.id, title.to_lowercase()),
            provider: "lastfm".into(),
            provider_id: format!("{}:{}", artist.id, title.to_lowercase()),
            source_url: url.clone(),
            artist: artist_name.to_owned(),
            title,
            artwork_url: lastfm_image(&item["album"]["image"]),
            provenance,
            ..Track::default()
        })
    }).collect()
}

pub fn lastfm_top_track_metadata_available(track: &Track) -> bool {
    track.provider == "lastfm"
        && track.provenance["source"] == "Last.fm top tracks"
        && track.provenance["provider"] == "lastfm"
        && track.provenance["artistRef"]["id"]
            .as_str()
            .is_some_and(|id| track.provider_id == format!("{id}:{}", track.title.to_lowercase()))
        && !track.artist.trim().is_empty()
        && !track.title.trim().is_empty()
        && track.provenance["manualFields"]["artist"] != true
        && track.provenance["manualFields"]["title"] != true
}

fn lastfm_artist_ref(track: &Track) -> Option<ArtistRef> {
    let artist = serde_json::from_value::<ArtistRef>(track.provenance["artistRef"].clone()).ok()?;
    if artist.provider == "musicbrainz" {
        return valid_mbid(&artist.id).then_some(artist);
    }
    lastfm_artist_url(&artist)?;
    Some(artist)
}

fn lastfm_artist_url(artist: &ArtistRef) -> Option<String> {
    let id = &artist.id;
    match artist.provider.as_str() {
        "spotify" if valid_spotify_id(id) => Some(format!("https://open.spotify.com/artist/{id}")),
        "youtube-music" if youtube_music_catalog::valid_artist_id(id) => {
            Some(youtube_music_catalog::artist_url(id))
        }
        "monochrome" if valid_monochrome_id(id) => {
            Some(format!("https://tracks.monochrome.st/artists/{id}"))
        }
        "discogs"
            if id.len() <= 20
                && id.bytes().all(|byte| byte.is_ascii_digit())
                && id.parse::<u64>().is_ok_and(|number| number > 0) =>
        {
            Some(format!("https://www.discogs.com/artist/{id}"))
        }
        _ => None,
    }
}

fn lastfm_musicbrainz_artist_url_relation(
    data: &Value,
    expected_url: &str,
) -> Result<Option<ArtistRef>, ()> {
    if data["resource"].as_str() != Some(expected_url) {
        return Err(());
    }
    let ids = data["relations"]
        .as_array()
        .ok_or(())?
        .iter()
        .filter(|relation| relation["target-type"] == "artist")
        .map(|relation| {
            relation["artist"]["id"]
                .as_str()
                .filter(|id| valid_crosswalk_mbid(id))
        })
        .collect::<Option<std::collections::BTreeSet<_>>>()
        .ok_or(())?;
    if ids.len() > 1 {
        return Err(());
    }
    Ok(ids.first().map(|id| ArtistRef {
        provider: "musicbrainz".into(),
        id: id.to_string(),
    }))
}

fn lastfm_youtube_artist_candidate<'a>(
    artist: &ArtistRef,
    name: &str,
    candidates: &'a [ArtistSearchResult],
) -> Option<&'a ArtistRef> {
    let normalized = matching::normalize(name);
    if normalized.is_empty() {
        return None;
    }
    let mut exact = candidates.iter().filter(|candidate| {
        candidate.artist.provider == youtube_music_catalog::PROVIDER
            && youtube_music_catalog::valid_artist_id(&candidate.artist.id)
            && (artist.provider != youtube_music_catalog::PROVIDER || candidate.artist == *artist)
            && matching::normalize(&candidate.name) == normalized
    });
    let candidate = &exact.next()?.artist;
    exact.next().is_none().then_some(candidate)
}

fn lastfm_recording_proof_key(track: &Track, artist: &ArtistRef) -> String {
    let artist_name = matching::normalize(&track.artist);
    let title = matching::normalize(&track.title);
    let version = matching::normalize(track.version.as_deref().unwrap_or_default());
    format!(
        "{:x}",
        Sha256::digest(format!(
            "{}\0{}\0{}\0{artist_name}\0{title}\0{version}",
            artist.provider, artist.id, track.provider_id,
        ))
    )
}

pub fn cache_lastfm_recording_proof(
    store: &Store,
    track: &Track,
    proof: &Value,
) -> Result<(), String> {
    let artist = lastfm_artist_ref(track).ok_or("Missing Last.fm artist identity")?;
    store.set_provider_cache(
        LASTFM_RECORDING_PROOF_CACHE,
        &lastfm_recording_proof_key(track, &artist),
        proof,
        LASTFM_RECORDING_PROOF_TTL,
    )
}

pub fn lastfm_artist_proof_matches(store: &Store, track: &Track, proof: &Value) -> bool {
    if track.provider != "lastfm" || proof["provider"] != "musicbrainz" || proof["verified"] != true
    {
        return false;
    }
    let Some(artist) = lastfm_artist_ref(track) else {
        return false;
    };
    let Some(mbid) = proof["artistMbid"].as_str().filter(|id| valid_mbid(id)) else {
        return false;
    };
    if artist.provider == "musicbrainz" {
        if artist.id != mbid {
            return false;
        }
    } else {
        let identity = &proof["artistIdentity"];
        let Some(relation) = identity["relationshipUrl"].as_str() else {
            return false;
        };
        if proof["artistCredit"][0]["artist"]["id"].as_str() != Some(mbid)
            || serde_json::from_value::<ArtistRef>(identity["artistRef"].clone())
                .ok()
                .as_ref()
                != Some(&artist)
            || !catalog_artist_crosswalk::cached_musicbrainz_relation(store, &artist)
                .is_some_and(|(musicbrainz, url)| musicbrainz.id == mbid && url == relation)
        {
            return false;
        }
    }
    store
        .get_provider_cache(
            LASTFM_RECORDING_PROOF_CACHE,
            &lastfm_recording_proof_key(track, &artist),
        )
        .ok()
        .flatten()
        .is_some_and(|cached| equivalent_lastfm_recording_proof(&cached, proof))
}

fn equivalent_lastfm_recording_proof(cached: &Value, proof: &Value) -> bool {
    let (Some(cached), Some(proof)) = (cached.as_object(), proof.as_object()) else {
        return false;
    };
    // JavaScript sends a whole-second duration such as 201.0 back as 201.
    // All other fields remain exactly bound to server-generated evidence.
    let duration = cached.get("durationSeconds").and_then(Value::as_f64);
    duration.is_some_and(|value| (1.0..=86_400.0).contains(&value))
        && duration == proof.get("durationSeconds").and_then(Value::as_f64)
        && cached.len() == proof.len()
        && cached
            .iter()
            .all(|(key, value)| key == "durationSeconds" || proof.get(key) == Some(value))
}

pub fn strip_unverified_lastfm_recording_proof(store: &Store, track: &mut Track) {
    if track.provider != "lastfm" {
        return;
    }
    let proof = &track.provenance["playbackLastfmMusicBrainzProof"];
    if proof.is_null() || lastfm_artist_proof_matches(store, track, proof) {
        return;
    }
    let unverified_isrc = proof["isrc"]
        .as_str()
        .and_then(crate::recording_identity::normalize_isrc)
        .is_some_and(|isrc| {
            track
                .isrc
                .as_deref()
                .and_then(crate::recording_identity::normalize_isrc)
                .as_deref()
                == Some(isrc.as_str())
        })
        && track.provenance["manualFields"]["isrc"] != true;
    let unverified_album = proof["album"]
        .as_str()
        .is_some_and(|album| track.album.as_deref() == Some(album))
        && track.provenance["manualFields"]["album"] != true;
    let unverified_recording = proof["recordingMbid"]
        .as_str()
        .is_some_and(|id| track.provenance["recordingId"].as_str() == Some(id))
        && track.provenance["manualFields"]["recordingId"] != true;
    if unverified_isrc {
        track.isrc = None;
    }
    if unverified_album {
        track.album = None;
    }
    if let Some(provenance) = track.provenance.as_object_mut() {
        if unverified_recording {
            provenance.remove("recordingId");
        }
        provenance.remove("playbackLastfmMusicBrainzProof");
    }
}

fn lastfm_top_track_metadata(track: &Track, info: &Value) -> Option<Track> {
    let artist = info["artist"]["name"].as_str()?;
    if matching::normalize(artist) != matching::normalize(&track.artist) {
        return None;
    }
    let title = info["name"]
        .as_str()
        .filter(|title| !title.trim().is_empty() && title.len() <= 512)
        .filter(|title| !title.chars().any(char::is_control))?;
    let duration = info["duration"]
        .as_u64()
        .or_else(|| info["duration"].as_str()?.parse::<u64>().ok())
        .filter(|duration| (1000..=86_400_000).contains(duration));
    let mut refreshed = track.clone();
    refreshed.title = title.to_owned();
    if track.provenance["manualFields"]["durationSeconds"] != true {
        if let Some(duration) = duration {
            refreshed.duration_seconds = Some(duration as f64 / 1000.0);
        }
    }
    // Last.fm associations nominate candidates for later corroboration; they
    // do not identify an edition or supply verified recording credits.
    if matching::normalize(title) == matching::normalize(&track.title) {
        let album = info["album"]["title"]
            .as_str()
            .filter(|value| !value.trim().is_empty() && value.len() <= 512)
            .filter(|value| !value.chars().any(char::is_control));
        let mbid = info["mbid"].as_str().filter(|value| valid_mbid(value));
        if album.is_some() || mbid.is_some() {
            refreshed.provenance["playbackLastfmCandidates"] = json!({
                "album": album, "recordingMbid": mbid, "verified": false
            });
        }
    }
    if refreshed.artwork_url.is_none() && track.provenance["manualFields"]["artworkUrl"] != true {
        refreshed.artwork_url = lastfm_image(&info["album"]["image"]);
    }
    Some(refreshed)
}

#[derive(Clone, Copy)]
struct LastfmRecordingHints<'a> {
    album: Option<&'a str>,
    recording_id: Option<&'a str>,
    duration: Option<f64>,
    single_artist: bool,
}

impl<'a> LastfmRecordingHints<'a> {
    fn from_track(track: &'a Track) -> Self {
        let hints = &track.provenance["playbackLastfmCandidates"];
        Self {
            album: hints["album"].as_str().filter(|s| !s.is_empty()),
            recording_id: hints["recordingMbid"].as_str().filter(|id| valid_mbid(id)),
            duration: track.duration_seconds,
            single_artist: false,
        }
    }
}

#[derive(Debug, PartialEq)]
struct LastfmCatalogSongLead<'a> {
    artist_id: &'a str,
    album: &'a str,
    album_browse_id: &'a str,
    video_id: &'a str,
    duration: f64,
}

fn lastfm_catalog_song_lead<'a>(
    track: &Track,
    candidates: &'a [Candidate],
) -> Result<LastfmCatalogSongLead<'a>, &'static str> {
    use crate::recording_identity::{parse_recording_text, search_fold, version_categories};

    let request_title = parse_recording_text(&track.title);
    if candidates.len() > 8
        || request_title.parsing_incomplete
        || !request_title.annotations.is_empty()
        || track
            .version
            .as_deref()
            .is_some_and(|version| !version.trim().is_empty())
    {
        return Err("no_lead");
    }
    let artist = lastfm_artist_ref(track).ok_or("unverified")?;
    let requested_artist = search_fold(&track.artist);
    let requested_title = search_fold(&track.title);
    let mut selected = None;
    for candidate in candidates {
        let Some(lead) = (|| {
            let metadata = candidate.source_metadata.as_ref()?;
            let video_id = candidate.id.strip_prefix("youtube:")?;
            if candidate.provider != "youtube"
                || metadata["playbackMusicCatalogCandidate"] != true
                || video_id.len() != 11
                || !video_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || candidate.url != format!("https://www.youtube.com/watch?v={video_id}")
            {
                return None;
            }
            let title = metadata["catalogTitle"].as_str()?;
            let parsed = parse_recording_text(title);
            if parsed.parsing_incomplete
                || !parsed.annotations.is_empty()
                || search_fold(title) != requested_title
                || search_fold(&candidate.title) != requested_title
            {
                return None;
            }
            // No inference from a flat performer string or partial joint credit.
            let [credit] = metadata["catalogArtistCredits"].as_array()?.as_slice() else {
                return None;
            };
            let artist_id = credit["providerId"]
                .as_str()
                .filter(|id| youtube_music_catalog::valid_artist_id(id))?;
            if credit["name"]
                .as_str()
                .is_none_or(|name| search_fold(name) != requested_artist)
                || artist.provider == youtube_music_catalog::PROVIDER && artist.id != artist_id
            {
                return None;
            }
            let album_browse_id = metadata["albumBrowseId"]
                .as_str()
                .filter(|id| crate::youtube_music::valid_playback_album_id(id))?;
            let album = metadata["catalogAlbum"]
                .as_str()
                .filter(|album| !album.trim().is_empty())?;
            let version = version_categories(album);
            if version.performance
                || version.mix
                || version.release
                || version.cover
                || track
                    .album
                    .as_deref()
                    .is_some_and(|requested| search_fold(requested) != search_fold(album))
            {
                return None;
            }
            let duration = metadata["catalogDurationSeconds"]
                .as_f64()
                .filter(|duration| (1.0..=86_400.0).contains(duration))?;
            if track
                .duration_seconds
                .is_some_and(|requested| (requested - duration).abs() > 2.0)
                || candidate
                    .duration_seconds
                    .is_none_or(|seconds| !seconds.is_finite() || (seconds - duration).abs() > 0.5)
            {
                return None;
            }
            Some(LastfmCatalogSongLead {
                artist_id,
                album,
                album_browse_id,
                video_id,
                duration,
            })
        })() else {
            continue;
        };
        match &selected {
            Some(existing) if existing != &lead => return Err("conflict"),
            None => selected = Some(lead),
            Some(_) => {}
        }
    }
    selected.ok_or("no_lead")
}

#[cfg(test)]
fn corroborate_lastfm_recording(track: &Track, artist_id: &str, page: &Value) -> Option<Value> {
    corroborate_lastfm_recording_with_hints(
        track,
        artist_id,
        LastfmRecordingHints::from_track(track),
        page,
        100,
    )
}

// A complete MusicBrainz search establishes whether exactly one recording
// supports hints. Neither a title nor a shared artist name proves a recording.
fn corroborate_lastfm_recording_with_hints(
    track: &Track,
    artist_id: &str,
    hints: LastfmRecordingHints<'_>,
    page: &Value,
    search_limit: usize,
) -> Option<Value> {
    let rows = page["recordings"].as_array()?;
    let count = page["count"].as_u64()?;
    if count as usize != rows.len() || rows.len() > search_limit {
        return None;
    }
    corroborate_lastfm_recordings(track, artist_id, hints, rows)
}

fn lastfm_primary_recording_matches(track: &Track, artist_id: &str, row: &Value) -> bool {
    row["id"].as_str().is_some_and(valid_mbid)
        && row["video"] != true
        && row["title"].as_str().is_some_and(|title| matching::normalize(title) == matching::normalize(&track.title))
        && row["artist-credit"].as_array().and_then(|credits| credits.first())
            .and_then(|credit| credit["artist"]["id"].as_str()) == Some(artist_id)
        // Disambiguation can carry a performance version absent from the title.
        && row["disambiguation"].as_str().is_none_or(|value| value.trim().is_empty())
}

fn corroborate_lastfm_recordings(
    track: &Track,
    artist_id: &str,
    hints: LastfmRecordingHints<'_>,
    rows: &[Value],
) -> Option<Value> {
    let album = hints.album;
    let mbid = hints.recording_id;
    if album.is_none() && mbid.is_none() {
        return None;
    }
    let mut matches = rows.iter().filter(|row| {
        let Some(id) = row["id"].as_str().filter(|id| valid_mbid(id)) else {
            return false;
        };
        if mbid.is_some_and(|expected| !id.eq_ignore_ascii_case(expected)) {
            return false;
        }
        if !lastfm_primary_recording_matches(track, artist_id, row)
            || hints.single_artist
                && !row["artist-credit"]
                    .as_array()
                    .is_some_and(|credits| credits.len() == 1)
        {
            return false;
        }
        let duration = row["length"]
            .as_f64()
            .map(|v| v / 1000.0)
            .filter(|v| v.is_finite() && *v >= 1.0 && *v <= 86400.0);
        if duration.is_none()
            || track
                .duration_seconds
                .into_iter()
                .chain(hints.duration)
                .any(|constraint| duration.is_some_and(|actual| (constraint - actual).abs() > 2.0))
        {
            return false;
        }
        if let Some(album) = album {
            if !row["releases"].as_array().is_some_and(|releases| {
                releases.iter().any(|r| {
                    r["title"].as_str().is_some_and(|title| {
                        matching::normalize(title) == matching::normalize(album)
                    })
                })
            }) {
                return false;
            }
        }
        true
    });
    let row = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(json!({"provider":"musicbrainz", "verified":true,
        "recordingMbid":row["id"], "artistMbid":artist_id,
        "album":album, "durationSeconds":row["length"].as_f64()? / 1000.0,
        "artistCredit":row["artist-credit"], "searchCount":rows.len()}))
}

// A recording search hit is not an ISRC authority. Bind the code to a
// separately read exact recording and reject malformed or ambiguous sets.
fn lastfm_verified_recording_isrc(track: &Track, proof: &Value, details: &Value) -> Option<String> {
    if details["id"].as_str()? != proof["recordingMbid"].as_str()?
        || details["title"]
            .as_str()
            .is_none_or(|title| matching::normalize(title) != matching::normalize(&track.title))
        || details["artist-credit"].as_array()?.first()?["artist"]["id"].as_str()?
            != proof["artistMbid"].as_str()?
        || details["video"] == true
        || details["disambiguation"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    {
        return None;
    }
    let duration = details["length"].as_f64()? / 1000.0;
    if !duration.is_finite() || (duration - proof["durationSeconds"].as_f64()?).abs() > 2.0 {
        return None;
    }
    let rows = details["isrcs"].as_array()?;
    let codes = rows
        .iter()
        .map(|row| crate::recording_identity::normalize_isrc(row.as_str()?))
        .collect::<Option<std::collections::BTreeSet<_>>>()?;
    (codes.len() == 1)
        .then(|| codes.into_iter().next())
        .flatten()
}

fn verified_lastfm_track_artwork(track: &Track, info: &Value) -> Option<String> {
    let artist = info["artist"]["name"].as_str()?;
    let title = info["name"].as_str()?;
    if track.provenance["manualFields"]["artworkUrl"] == true
        || matching::normalize(artist) != matching::normalize(&track.artist)
        || matching::normalize(title) != matching::normalize(&track.title)
    {
        return None;
    }
    lastfm_image(&info["album"]["image"])
}

fn artist_relationship(
    artist_name: &str,
    artist_provider: &str,
    artist_id: &str,
    related_name: &str,
    related_provider: &str,
    related_id: &str,
    role: &str,
    source_url: &str,
    related_url: &str,
    description: Option<String>,
) -> ArtistCollaboration {
    ArtistCollaboration {
        credits: vec![
            ArtistCredit {
                name: artist_name.into(),
                artist: Some(ArtistRef {
                    provider: artist_provider.to_lowercase(),
                    id: artist_id.into(),
                }),
                role: "artist".into(),
                credited_as: None,
                join_phrase: None,
                source_url: source_url.into(),
            },
            ArtistCredit {
                name: related_name.into(),
                artist: Some(ArtistRef {
                    provider: related_provider.into(),
                    id: related_id.into(),
                }),
                role: role.into(),
                credited_as: None,
                join_phrase: None,
                source_url: related_url.into(),
            },
        ],
        description,
        title: None,
        date: None,
        attributes: Vec::new(),
        source_url: source_url.into(),
    }
}

/// MusicBrainz relation dates as "begin / end" (the frontend's range format).
fn musicbrainz_relation_dates(relation: &Value) -> Option<String> {
    let begin = relation["begin"].as_str().unwrap_or("").trim();
    let end = relation["end"].as_str().unwrap_or("").trim();
    match (begin.is_empty(), end.is_empty()) {
        (true, true) => None,
        (false, true) if relation["ended"].as_bool() == Some(true) => Some(begin.to_owned()),
        _ => Some(format!("{begin} / {end}")),
    }
}

fn parse_musicbrainz_artist_relations(
    data: &Value,
    selected_artist: &ArtistRef,
    source_url: &str,
) -> Vec<ArtistCollaboration> {
    let name = data["name"].as_str().unwrap_or("Unknown artist");
    let mut output = Vec::new();
    for relation in data["relations"].as_array().into_iter().flatten() {
        let role = relation["type"].as_str().unwrap_or("related artist");
        let mut item = if let Some(related) = relation["artist"].as_object() {
            let Some(id) = related.get("id").and_then(Value::as_str) else {
                continue;
            };
            let related_name = related
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown artist");
            artist_relationship(
                name,
                &selected_artist.provider,
                &selected_artist.id,
                related_name,
                "musicbrainz",
                id,
                role,
                source_url,
                &format!("https://musicbrainz.org/artist/{id}"),
                relation["direction"]
                    .as_str()
                    .map(|direction| format!("Relationship direction: {direction}")),
            )
        } else if let Some(label) = relation["label"].as_object() {
            let Some(id) = label.get("id").and_then(Value::as_str) else {
                continue;
            };
            let label_name = label
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown label");
            let mut item = artist_relationship(
                name,
                &selected_artist.provider,
                &selected_artist.id,
                label_name,
                "musicbrainz",
                id,
                &format!("label {role}"),
                source_url,
                &format!("https://musicbrainz.org/label/{id}"),
                None,
            );
            // Labels are not artists; keep them out of artist navigation.
            item.credits[1].artist = None;
            item
        } else {
            continue;
        };
        item.date = musicbrainz_relation_dates(relation);
        item.attributes = relation["attributes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|attribute| !attribute.is_empty())
            .map(str::to_owned)
            .collect();
        output.push(item);
    }
    output
}

fn parse_discogs_alias_relations(
    data: &Value,
    selected_artist: &ArtistRef,
    source_url: &str,
) -> Vec<ArtistCollaboration> {
    let name = data["name"]
        .as_str()
        .or(data["title"].as_str())
        .unwrap_or("Unknown artist");
    let mut output = Vec::new();
    for alias in data["aliases"].as_array().into_iter().flatten() {
        let (Some(id), Some(alias_name)) = (
            alias["id"].as_u64().map(|id| id.to_string()),
            alias["name"].as_str(),
        ) else {
            continue;
        };
        output.push(artist_relationship(
            name,
            &selected_artist.provider,
            &selected_artist.id,
            alias_name,
            "discogs",
            &id,
            "is person",
            source_url,
            &format!("https://www.discogs.com/artist/{id}"),
            Some("Relationship direction: forward".into()),
        ));
    }
    let known = output
        .iter()
        .map(|item| matching::normalize(&item.credits[1].name))
        .chain(std::iter::once(matching::normalize(name)))
        .collect::<std::collections::HashSet<_>>();
    let mut seen = known;
    for variation in data["namevariations"].as_array().into_iter().flatten() {
        let Some(variation) = variation.as_str().map(str::trim).filter(|v| !v.is_empty()) else {
            continue;
        };
        if !seen.insert(matching::normalize(variation)) {
            continue;
        }
        let mut item = artist_relationship(
            name,
            &selected_artist.provider,
            &selected_artist.id,
            variation,
            "discogs",
            "",
            "name variation",
            source_url,
            source_url,
            Some("Relationship direction: forward".into()),
        );
        item.credits[1].artist = None;
        output.push(item);
    }
    output
}

fn parse_discogs_artist_relations(
    data: &Value,
    selected_artist: &ArtistRef,
    source_url: &str,
) -> Vec<ArtistCollaboration> {
    let name = data["name"]
        .as_str()
        .or(data["title"].as_str())
        .unwrap_or("Unknown artist");
    let mut output = Vec::new();
    for (field, role) in [("members", "Member"), ("groups", "Group member of")] {
        for related in data[field].as_array().into_iter().flatten() {
            let Some(id) = related["id"].as_u64().map(|id| id.to_string()) else {
                continue;
            };
            let Some(related_name) = related["name"].as_str() else {
                continue;
            };
            let related_url = format!("https://www.discogs.com/artist/{id}");
            output.push(artist_relationship(
                name,
                &selected_artist.provider,
                &selected_artist.id,
                related_name,
                "discogs",
                &id,
                role,
                source_url,
                &related_url,
                related["active"].as_bool().map(|active| {
                    if active {
                        "Active relationship".into()
                    } else {
                        "Former relationship".into()
                    }
                }),
            ));
        }
    }
    output
}

fn named_items(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["name"].as_str().or(item.as_str()).map(str::to_owned))
        .filter(|name| !name.trim().is_empty())
        .collect()
}

fn musicbrainz_release_group_search_query(query: &str) -> String {
    // Keep the full literal query for title-only and artist-only searches,
    // then add bounded artist/title splits for combined natural-language
    // queries such as "Kendrick Lamar good kid".
    let escaped_phrase = |phrase: &str| {
        phrase
            .chars()
            .flat_map(|character| {
                if matches!(
                    character,
                    '+' | '-'
                        | '&'
                        | '|'
                        | '!'
                        | '('
                        | ')'
                        | '{'
                        | '}'
                        | '['
                        | ']'
                        | '^'
                        | '"'
                        | '~'
                        | '*'
                        | '?'
                        | ':'
                        | '\\'
                        | '/'
                ) {
                    vec!['\\', character]
                } else {
                    vec![character]
                }
            })
            .collect::<String>()
    };
    let phrase = escaped_phrase(query);
    let mut clauses = vec![
        format!("releasegroup:\"{phrase}\""),
        format!("artist:\"{phrase}\""),
        format!("artistname:\"{phrase}\""),
    ];
    let words = query.split_whitespace().collect::<Vec<_>>();
    if (3..=8).contains(&words.len()) {
        for split in 1..words.len() {
            let left = escaped_phrase(&words[..split].join(" "));
            let right = escaped_phrase(&words[split..].join(" "));
            clauses.push(format!(
                "(artistname:\"{left}\" AND releasegroup:\"{right}\")"
            ));
            clauses.push(format!(
                "(releasegroup:\"{left}\" AND artistname:\"{right}\")"
            ));
        }
    }
    clauses.join(" OR ")
}

const DISCOGS_BIOGRAPHY_REFERENCE_CAP: usize = 12;

/// Strip Discogs' numeric same-name disambiguation suffix, e.g. "Herb Alpert (2)".
fn clean_discogs_display_name(name: &str) -> String {
    let trimmed = name.trim();
    if let Some(open) = trimmed.rfind(" (") {
        let digits = &trimmed[open + 2..];
        if let Some(digits) = digits.strip_suffix(')') {
            if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return trimmed[..open].trim_end().to_owned();
            }
        }
    }
    trimmed.to_owned()
}

/// Discogs lookup path, provider-cache namespace and display field per reference kind.
fn discogs_entity_lookup(kind: char) -> (&'static str, &'static str, &'static str) {
    match kind {
        'a' => ("artists", "artists.entity.discogs.artist", "name"),
        'r' => ("releases", "artists.entity.discogs.release", "title"),
        'm' => ("masters", "artists.entity.discogs.master", "title"),
        _ => ("labels", "artists.entity.discogs.label", "name"),
    }
}

/// Split a biography's ID references into names known without the network
/// (embedded relations, then `cache(namespace, id)`) and those still pending.
fn fill_discogs_biography_entities(
    text: &str,
    data: &Value,
    cache: impl Fn(&str, &str) -> Option<Value>,
) -> (BTreeMap<String, String>, Vec<(char, String)>) {
    let embedded = embedded_discogs_names(data);
    let mut resolved = BTreeMap::new();
    let mut pending = Vec::new();
    for (kind, id) in discogs_profile_refs(text, DISCOGS_BIOGRAPHY_REFERENCE_CAP) {
        let key = format!("{kind}{id}");
        if let Some(name) = embedded.get(&key) {
            resolved.insert(key, name.clone());
            continue;
        }
        let (_, namespace, field) = discogs_entity_lookup(kind);
        match cache(namespace, &id)
            .and_then(|value| value[field].as_str().map(clean_discogs_display_name))
            .filter(|name| !name.is_empty())
        {
            Some(name) => {
                resolved.insert(key, name);
            }
            None => pending.push((kind, id)),
        }
    }
    (resolved, pending)
}

/// Collect unique ID-only references like `[a104680]`, `[r1]`, `[m2]`, `[l3]`
/// in first-seen order, at most `cap` of them.
fn discogs_profile_refs(text: &str, cap: usize) -> Vec<(char, String)> {
    let bytes = text.as_bytes();
    let mut refs: Vec<(char, String)> = Vec::new();
    let mut index = 0;
    while index + 2 < bytes.len() && refs.len() < cap {
        if bytes[index] == b'[' {
            let kind = bytes[index + 1].to_ascii_lowercase();
            if matches!(kind, b'a' | b'r' | b'm' | b'l') {
                // Master/release IDs may include '='. Artist and label names can be numeric.
                let start = index
                    + 2
                    + usize::from(matches!(kind, b'm' | b'r') && bytes[index + 2] == b'=');
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end > start && end - start <= 12 && end < bytes.len() && bytes[end] == b']' {
                    let reference = (kind as char, text[start..end].to_owned());
                    if !refs.contains(&reference) {
                        refs.push(reference);
                    }
                    index = end;
                }
            }
        }
        index += 1;
    }
    refs
}

/// Artist names already present in a Discogs artist response (itself, members,
/// groups, aliases), keyed like `a104680`.
fn embedded_discogs_names(data: &Value) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    let mut add = |item: &Value| {
        if let (Some(id), Some(name)) = (item["id"].as_u64(), item["name"].as_str()) {
            let name = clean_discogs_display_name(name);
            if !name.is_empty() {
                names.entry(format!("a{id}")).or_insert(name);
            }
        }
    };
    add(data);
    for field in ["members", "groups", "aliases"] {
        for item in data[field].as_array().into_iter().flatten() {
            add(item);
        }
    }
    names
}

fn string_array(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
fn nonempty(value: Option<&str>) -> Option<String> {
    value.filter(|s| !s.trim().is_empty()).map(str::to_owned)
}
fn dedupe(values: Vec<String>) -> Vec<String> {
    let mut result = Vec::new();
    for value in values {
        if !result
            .iter()
            .any(|item: &String| item.eq_ignore_ascii_case(&value))
        {
            result.push(value);
        }
    }
    result
}
fn extend_unique(target: &mut Vec<String>, source: Vec<String>) {
    for value in source {
        if !target.contains(&value) {
            target.push(value);
        }
    }
}
fn dedupe_source_tags(values: Vec<ArtistTag>) -> Vec<ArtistTag> {
    let mut result = Vec::new();
    for value in values {
        if !result.iter().any(|existing: &ArtistTag| {
            existing.provider == value.provider
                && existing.kind == value.kind
                && existing.name.eq_ignore_ascii_case(&value.name)
        }) {
            result.push(value);
        }
    }
    result
}
fn year_from_date(date: &str) -> Option<u32> {
    date.get(0..4)?.parse().ok()
}
fn parse_cursor(cursor: Option<&str>) -> Result<u32, String> {
    let value = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| "Invalid artist page cursor")?;
    if value > 100_000 {
        return Err("Artist page cursor is out of range".into());
    }
    Ok(value)
}
fn parse_release_cursor(cursor: Option<&str>) -> Result<(Option<u32>, Option<u32>), String> {
    let Some(value) = cursor else {
        return Ok((Some(0), Some(1)));
    };
    if let Some(rest) = value.strip_prefix("r3:") {
        let (mb, discogs) = rest.split_once(':').ok_or("Invalid artist page cursor")?;
        let mb = if mb == "x" {
            None
        } else {
            Some(
                mb.parse::<u32>()
                    .map_err(|_| "Invalid artist page cursor")?,
            )
        };
        let discogs = if discogs == "x" {
            None
        } else {
            Some(
                discogs
                    .parse::<u32>()
                    .map_err(|_| "Invalid artist page cursor")?,
            )
        };
        if mb.is_some_and(|offset| offset > 100_000)
            || discogs.is_some_and(|page| !(1..=100_001).contains(&page))
        {
            return Err("Artist page cursor is out of range".into());
        }
        return Ok((mb, discogs));
    }
    if let Some(rest) = value.strip_prefix("r2:") {
        let (mb, discogs) = rest.split_once(':').ok_or("Invalid artist page cursor")?;
        let mb = mb
            .parse::<u32>()
            .map_err(|_| "Invalid artist page cursor")?;
        let discogs = discogs
            .parse::<u32>()
            .map_err(|_| "Invalid artist page cursor")?;
        if mb > 100_000 || !(1..=100_001).contains(&discogs) {
            return Err("Artist page cursor is out of range".into());
        }
        return Ok((Some(mb), Some(discogs)));
    }
    let legacy = parse_cursor(Some(value))?;
    Ok((Some(legacy), Some(legacy / ARTIST_LIST_PAGE_SIZE + 1)))
}
fn validate_artist_ref(artist: &ArtistRef) -> Result<(), String> {
    match artist.provider.as_str() {
        crate::bandcamp_artist_catalog::PROVIDER
            if crate::bandcamp_artist_http::native_artist_origin(&artist.id).is_some() =>
        {
            Ok(())
        }
        youtube_music_catalog::PROVIDER if youtube_music_catalog::valid_artist_id(&artist.id) => {
            Ok(())
        }
        "musicbrainz" if uuid_like(&artist.id) => Ok(()),
        "monochrome" if valid_monochrome_id(&artist.id) => Ok(()),
        "discogs"
            if !artist.id.is_empty()
                && artist.id.len() <= 20
                && artist.id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Ok(())
        }
        _ => Err("Invalid artist provider identity".into()),
    }
}
fn uuid_like(id: &str) -> bool {
    id.len() == 36
        && id.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}
/// Records a fetched biography once per source; blank text is ignored.
fn push_biography_option(
    options: &mut Vec<ArtistBiographyOption>,
    source: &str,
    text: Option<String>,
    url: Option<String>,
) {
    if let Some(text) = text.filter(|value| !value.trim().is_empty()) {
        if !options.iter().any(|option| option.source == source) {
            options.push(ArtistBiographyOption {
                source: source.to_owned(),
                text,
                url,
            });
        }
    }
}

/// Records a found photo once per source.
fn push_image_option(options: &mut Vec<ArtistImageOption>, source: &str, url: Option<String>) {
    if let Some(url) = url.filter(|value| !value.is_empty()) {
        if !options.iter().any(|option| option.source == source) {
            options.push(ArtistImageOption {
                source: source.to_owned(),
                url,
            });
        }
    }
}

/// Fills an empty biography with `text`, labelling its source; an existing biography wins.
fn fill_biography(
    biography: &mut Option<String>,
    source: &mut Option<String>,
    text: Option<String>,
    label: &str,
) {
    if biography.is_none() {
        if let Some(text) = text.filter(|value| !value.trim().is_empty()) {
            *biography = Some(text);
            *source = Some(label.to_owned());
        }
    }
}

fn wikidata_item_id(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !matches!(url.host_str(), Some("www.wikidata.org" | "wikidata.org"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let id = url.path().strip_prefix("/wiki/")?;
    if !(2..=24).contains(&id.len())
        || !id.starts_with('Q')
        || !id[1..].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(id.to_owned())
}
fn wikipedia_summary_url(title: &str) -> Option<Url> {
    let mut url = Url::parse("https://en.wikipedia.org/api/rest_v1/page/summary/").ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(title);
    Some(url)
}

fn wikipedia_sitelink(qid: &str, raw: &Value) -> Option<String> {
    let entity = &raw["entities"][qid];
    if entity["id"].as_str()? != qid {
        return None;
    }
    let title = entity["sitelinks"]["enwiki"]["title"].as_str()?.trim();
    if title.is_empty() || title.len() > 512 {
        return None;
    }
    Some(title.to_owned())
}

fn wikipedia_summary(qid: &str, raw: &Value) -> Option<(String, String)> {
    if raw["wikibase_item"].as_str()? != qid || raw["type"].as_str()? != "standard" {
        return None;
    }
    let text = raw["extract"].as_str()?.trim();
    if text.is_empty() || text.len() > 20_000 {
        return None;
    }
    let url = Url::parse(raw["content_urls"]["desktop"]["page"].as_str()?).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("en.wikipedia.org")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !url.path().starts_with("/wiki/")
    {
        return None;
    }
    Some((text.to_owned(), url.to_string()))
}

fn wikidata_portrait_urls(qid: &str, raw: &Value) -> Option<(String, String)> {
    let entity = &raw["entities"][qid];
    if entity["id"] != qid {
        return None;
    }
    let claims = entity["claims"]["P18"].as_array()?;
    let claim = claims
        .iter()
        .find(|c| c["rank"] == "preferred")
        .or_else(|| claims.iter().find(|c| c["rank"] == "normal"))?;
    if claim["mainsnak"]["snaktype"] != "value" || claim["mainsnak"]["datatype"] != "commonsMedia" {
        return None;
    }
    let name = claim["mainsnak"]["datavalue"]["value"].as_str()?;
    let lower = name.to_ascii_lowercase();
    if name.is_empty()
        || name.len() > 512
        || name.chars().any(char::is_control)
        || ![".jpg", ".jpeg", ".png", ".webp"]
            .iter()
            .any(|ext| lower.ends_with(ext))
    {
        return None;
    }
    let mut image = Url::parse("https://commons.wikimedia.org/wiki/Special:FilePath/").ok()?;
    image.path_segments_mut().ok()?.pop_if_empty().push(name);
    image.query_pairs_mut().append_pair("width", "300");
    let mut source = Url::parse("https://commons.wikimedia.org/wiki/").ok()?;
    source
        .path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push(&format!("File:{name}"));
    Some((image.to_string(), source.to_string()))
}

fn secure_url(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw).ok()?;
    if url.scheme() == "http" {
        url.set_scheme("https").ok()?;
    }
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url.to_string())
}
fn link_provider(url: &str) -> Option<String> {
    let host = Url::parse(url).ok()?.host_str()?.to_owned();
    if host == "music.youtube.com" {
        Some(youtube_music_catalog::PROVIDER.into())
    } else if host.ends_with("discogs.com") {
        Some("discogs".into())
    } else if host.ends_with("musicbrainz.org") {
        Some("musicbrainz".into())
    } else if host.ends_with("last.fm") {
        Some("lastfm".into())
    } else {
        Some(host)
    }
}
fn catalog_release_relation_urls(data: &Value) -> Vec<String> {
    data["relations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["url"]["resource"].as_str())
        .filter_map(|resource| {
            let mut url = Url::parse(resource).ok()?;
            if url.scheme() != "https"
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
            {
                return None;
            }
            let parts = url
                .path()
                .trim_end_matches('/')
                .split('/')
                .collect::<Vec<_>>();
            match (url.host_str()?, parts.as_slice()) {
                ("open.spotify.com", ["", "album", id]) if valid_spotify_id(id) => {}
                ("music.youtube.com", ["", "browse", id])
                    if crate::youtube_music::valid_playback_album_id(id) => {}
                (
                    "listen.tidal.com" | "tidal.com",
                    ["", "album", id] | ["", "browse", "album", id],
                ) if id.parse::<u64>().is_ok_and(|id| id > 0) => {}
                ("www.discogs.com" | "discogs.com", ["", "release" | "master", id])
                    if id.split('-').next()?.parse::<u64>().is_ok_and(|id| id > 0) => {}
                ("www.deezer.com" | "deezer.com", ["", "album", id] | ["", _, "album", id])
                    if id.parse::<u64>().is_ok_and(|id| id > 0) => {}
                _ => return None,
            }
            url.set_query(None);
            url.set_fragment(None);
            Some(url.to_string())
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn exact_native_youtube_music_relation(data: &Value, mbid: &str, native_url: &str) -> Option<bool> {
    if data["id"].as_str() != Some(mbid)
        || !native_url
            .strip_prefix("https://music.youtube.com/channel/")
            .is_some_and(crate::youtube_music::catalog::valid_artist_id)
    {
        return None;
    }
    Some(data["relations"].as_array()?.iter().any(|relation| {
        relation["type"].as_str() == Some("youtube music")
            && relation["ended"].as_bool() == Some(false)
            && relation["url"]["resource"].as_str() == Some(native_url)
    }))
}

/// Accept only addresses that identify an artist in the target catalog.
fn catalog_artist_identity_url(resource: &str) -> Option<String> {
    let mut url = Url::parse(resource).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let parts = url
        .path()
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    match (url.host_str()?, parts.as_slice()) {
        ("open.spotify.com", ["", "artist", id]) if valid_spotify_id(id) => {}
        ("music.youtube.com" | "youtube.com" | "www.youtube.com", ["", "channel", id])
            if crate::youtube_music::catalog::valid_artist_id(id) => {}
        ("youtube.com" | "www.youtube.com", ["", handle])
            if handle.starts_with('@')
                && handle.len() > 1
                && handle.len() <= 101
                && handle
                    .bytes()
                    .skip(1)
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) => {}
        ("youtube.com" | "www.youtube.com", ["", "user", user])
            if !user.is_empty()
                && user.len() <= 100
                && user
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) => {}
        ("listen.tidal.com" | "tidal.com", ["", "artist", id] | ["", "browse", "artist", id])
            if id.parse::<u64>().is_ok_and(|id| id > 0) => {}
        ("www.discogs.com" | "discogs.com", ["", "artist", id])
            if id.split('-').next()?.parse::<u64>().is_ok_and(|id| id > 0) => {}
        ("www.deezer.com" | "deezer.com", ["", "artist", id] | ["", _, "artist", id])
            if id.parse::<u64>().is_ok_and(|id| id > 0) => {}
        (
            "tracks.monochrome.st" | "monochrome.tf" | "monochrome.samidy.com",
            ["", "artists", id],
        ) if !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') => {}
        ("soundcloud.com" | "www.soundcloud.com", ["", id])
            if !id.is_empty() && !matches!(*id, "search" | "discover" | "stream" | "you") => {}
        (host, [""] | ["", "music"])
            if host.ends_with(".bandcamp.com") && host != "daily.bandcamp.com" => {}
        _ => return None,
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

fn discogs_artist_id(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    if host != "discogs.com" && !host.ends_with(".discogs.com") {
        return None;
    }
    let segments = parsed.path_segments()?.collect::<Vec<_>>();
    let index = segments.iter().position(|part| *part == "artist")?;
    let raw_id = *segments.get(index + 1)?;
    let id = raw_id.split('-').next()?;
    id.parse::<u64>().ok().map(|_| id.to_owned())
}
fn musicbrainz_artist_id(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    if host != "musicbrainz.org" && !host.ends_with(".musicbrainz.org") {
        return None;
    }
    let segments = parsed.path_segments()?.collect::<Vec<_>>();
    let index = segments.iter().position(|part| *part == "artist")?;
    let id = *segments.get(index + 1)?;
    uuid_like(id).then(|| id.to_owned())
}
fn musicbrainz_id_for(artist: &ArtistRef, store: &Store) -> Result<Option<String>, String> {
    if artist.provider == "musicbrainz" {
        return Ok(Some(artist.id.clone()));
    }
    if artist.provider != "discogs" {
        return Ok(None);
    }
    if crate::storage::is_listening_guest_call() {
        return Ok(
            crate::catalog_artist_crosswalk::cached_musicbrainz(store, artist).map(|ref_| ref_.id),
        );
    }
    let mapping = store.get_artist_mapping("discogs", &artist.id)?;
    Ok(mapping.and_then(|value| value.strip_prefix("musicbrainz:").map(str::to_owned)))
}
fn strip_html(value: &str) -> String {
    use scraper::node::Node;
    let document = scraper::Html::parse_fragment(value);
    let mut output = String::new();
    for node in document.tree.root().descendants() {
        // HTML parsing decodes entities. Ignore active and embedded subtrees,
        // including their text, rather than stripping tags and keeping script.
        if node.ancestors().any(|ancestor| {
            matches!(ancestor.value(), Node::Element(element)
            if matches!(element.name(), "script" | "style" | "iframe" | "object" | "template"))
        }) {
            continue;
        }
        match node.value() {
            Node::Element(element) if element.name() == "br" => output.push('\n'),
            Node::Element(element)
                if matches!(
                    element.name(),
                    "p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                ) =>
            {
                if !output.trim().is_empty() {
                    output.push_str("\n\n");
                }
            }
            Node::Text(text) => output.push_str(text),
            _ => {}
        }
    }
    // Keep paragraph boundaries while cleaning provider whitespace.
    output
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn url_component(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}
fn lucene_escape(value: &str) -> String {
    value
        .chars()
        .flat_map(|ch| {
            if matches!(
                ch,
                '+' | '-'
                    | '&'
                    | '|'
                    | '!'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '^'
                    | '"'
                    | '~'
                    | '*'
                    | '?'
                    | ':'
                    | '\\'
                    | '/'
            ) {
                vec!['\\', ch]
            } else {
                vec![ch]
            }
        })
        .collect()
}

pub async fn musicbrainz_rate_limit() {
    use std::sync::OnceLock;
    use tokio::sync::Mutex;
    static LAST: OnceLock<Mutex<std::time::Instant>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(std::time::Instant::now() - Duration::from_secs(2)));
    let mut last = lock.lock().await;
    let elapsed = last.elapsed();
    if elapsed < Duration::from_secs(1) {
        tokio::time::sleep(Duration::from_secs(1) - elapsed).await;
    }
    *last = std::time::Instant::now();
}

// Guests share a small fraction of the catalog request budget. A host never
// queues behind this budget. Provider cooldowns apply even across guest calls.
#[derive(Default)]
struct GuestCatalogBudget {
    sent: std::collections::VecDeque<std::time::Instant>,
    retry: Option<std::time::Instant>,
}
impl GuestCatalogBudget {
    fn admit(&mut self, now: std::time::Instant) -> bool {
        self.sent
            .retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        if self.sent.len() >= 12 || self.retry.is_some_and(|until| now < until) {
            return false;
        }
        self.sent.push_back(now);
        true
    }
}
fn catalog_cooldown(provider: &str, response: &reqwest::Response) -> bool {
    if response.status().as_u16() != 429 && !response.headers().contains_key(header::RETRY_AFTER) {
        return false;
    }
    let seconds = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| {
            let s = v.to_str().ok()?;
            s.parse::<u64>().ok().or_else(|| {
                chrono::DateTime::parse_from_rfc2822(s)
                    .ok()
                    .map(|date| (date.timestamp() - chrono::Utc::now().timestamp()).max(1) as u64)
            })
        })
        .unwrap_or(60);
    let mut budget = catalog_budget(provider);
    budget.retry = budget
        .retry
        .max(std::time::Instant::now().checked_add(Duration::from_secs(seconds)));
    true
}

#[test]
fn guest_catalog_budget_limits_bursts_and_obeys_longer_cooldowns() {
    let mut b = GuestCatalogBudget::default();
    let now = std::time::Instant::now();
    for _ in 0..12 {
        assert!(b.admit(now));
    }
    assert!(!b.admit(now));
    b.retry = Some(now + Duration::from_secs(90));
    assert!(!b.admit(now + Duration::from_secs(61)));
    assert!(b.admit(now + Duration::from_secs(90)));
}
fn catalog_budget(provider: &str) -> std::sync::MutexGuard<'static, GuestCatalogBudget> {
    static LIMITS: std::sync::LazyLock<[std::sync::Mutex<GuestCatalogBudget>; 2]> =
        std::sync::LazyLock::new(Default::default);
    LIMITS[usize::from(provider == "lastfm")]
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

async fn discogs_rate_limit() -> Result<(), String> {
    use std::sync::OnceLock;
    use tokio::sync::Mutex;
    static LAST: OnceLock<Mutex<std::time::Instant>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(std::time::Instant::now() - Duration::from_secs(2)));
    // Guests never build a queue in front of the host.
    let guest = burrata_store::storage::is_guest_call();
    let mut last = if guest {
        lock.try_lock()
            .map_err(|_| "Catalog temporarily unavailable".to_owned())?
    } else {
        lock.lock().await
    };
    let elapsed = last.elapsed();
    if elapsed < Duration::from_secs(1) {
        tokio::time::sleep(Duration::from_secs(1) - elapsed).await;
    }
    if guest
        && catalog_budget("discogs")
            .retry
            .is_some_and(|until| std::time::Instant::now() < until)
    {
        return Err("Catalog temporarily unavailable".into());
    }
    *last = std::time::Instant::now();
    Ok(())
}

struct ServiceArtworkSteps<'a> {
    service: &'a ArtistService,
    credentials: &'a ArtistCredentials,
    image_for: &'a (dyn Fn(
        ArtistRef,
    ) -> futures_util::future::BoxFuture<'static, Result<Option<String>, String>>
             + Send
             + Sync),
}

impl ServiceArtworkSteps<'_> {
    /// The MusicBrainz identity the artist's links hang off.
    fn musicbrainz_id(&self, artist: &ArtistRef) -> Option<String> {
        if artist.provider == "musicbrainz" {
            return Some(artist.id.clone());
        }
        crate::catalog_artist_crosswalk::cached_musicbrainz(&self.service.store, artist)
            .map(|found| found.id)
    }

    async fn relations(&self, artist: &ArtistRef) -> Option<Value> {
        let id = self.musicbrainz_id(artist)?;
        tokio::time::timeout(
            Duration::from_secs(6),
            self.service.musicbrainz_artist_relations(&id),
        )
        .await
        .ok()?
        .ok()
    }
}

#[async_trait::async_trait]
impl crate::artist_artwork_chain::ArtworkSteps for ServiceArtworkSteps<'_> {
    async fn image(&self, artist: &ArtistRef) -> Result<Option<String>, String> {
        (self.image_for)(artist.clone()).await
    }

    async fn linked(&self, artist: &ArtistRef) -> Vec<ArtistRef> {
        let Some(data) = self.relations(artist).await else {
            return Vec::new();
        };
        let links = data["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["url"]["resource"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        crate::catalog_artist_crosswalk::linked_artist_refs(&links)
    }

    async fn name(&self, artist: &ArtistRef) -> Option<String> {
        self.relations(artist)
            .await?
            .get("name")?
            .as_str()
            .map(str::to_owned)
    }

    async fn search(
        &self,
        provider: &str,
        name: &str,
    ) -> Result<Vec<crate::artist_artwork_chain::NamedArtist>, String> {
        let call = async {
            if provider == "deezer" {
                return self.service.deezer_artist_search(name).await;
            }
            let page = self
                .service
                .search_artists_for_match(provider, name, 1, 10, self.credentials)
                .await?;
            Ok(page
                .results
                .into_iter()
                .map(|row| crate::artist_artwork_chain::NamedArtist {
                    artist: row.artist,
                    name: row.name,
                    image_url: row.image_url.as_deref().and_then(secure_url),
                })
                .collect())
        };
        tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .map_err(|_| "Artist search timed out".to_owned())?
    }

    async fn corroborates(&self, _artist: &ArtistRef, _candidate: &ArtistRef) -> bool {
        // No release comparison is available for these catalogs yet, so an
        // ambiguous name is never accepted.
        false
    }

    async fn homepage_image(&self, artist: &ArtistRef) -> Result<Option<String>, String> {
        let Some(data) = self.relations(artist).await else {
            return Ok(None);
        };
        let homepage = data["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|row| {
                (row["type"].as_str() == Some("official homepage"))
                    .then(|| row["url"]["resource"].as_str())
                    .flatten()
            });
        match homepage {
            Some(url) => crate::artist_artwork_chain::homepage_og_image(url).await,
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn guest_discogs_recordings_require_a_public_musicbrainz_link() {
        use crate::storage::{GuestSearchScope, GUEST_CALLER};
        let temp = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&temp.path().join("artists.sqlite")).unwrap();
        let discogs = ArtistRef {
            provider: "discogs".into(),
            id: "31".into(),
        };
        let owner_mbid = "a324e018-ebad-498d-a002-0b7eeaa0b07b";
        let public_mbid = "7b32ba22-4227-49e6-a8d2-1999fb8a99a0";
        store
            .save_artist_mapping("discogs", &discogs.id, &format!("musicbrainz:{owner_mbid}"))
            .unwrap();
        let guest = || GuestSearchScope {
            listening_guest: true,
            ..Default::default()
        };
        assert_eq!(
            musicbrainz_id_for(&discogs, &store).unwrap().as_deref(),
            Some(owner_mbid)
        );
        let hidden = GUEST_CALLER
            .scope(guest(), async {
                musicbrainz_id_for(&discogs, &store).unwrap()
            })
            .await;
        assert_eq!(hidden, None);
        crate::catalog_artist_crosswalk::cache_verified_musicbrainz(
            &store,
            &discogs,
            public_mbid,
            "https://www.discogs.com/artist/31",
        );
        let visible = GUEST_CALLER
            .scope(guest(), async {
                musicbrainz_id_for(&discogs, &store).unwrap()
            })
            .await;
        assert_eq!(visible.as_deref(), Some(public_mbid));
    }

    #[test]
    fn discogs_joining_words_keep_their_spaces() {
        let credits = discogs_credit_values(
            &json!([
                {"name":"Thom Yorke","join":"Feat"},
                {"name":"Radiohead","join":","},
                {"name":"Nils Frahm","join":""},
                {"name":"Burial","join":""},
            ]),
            "https://www.discogs.com/release/1",
            "Artist",
        );
        assert_eq!(
            format_discogs_credits(&credits),
            "Thom Yorke Feat Radiohead, Nils Frahm, Burial"
        );
    }

    #[test]
    fn plain_musicbrainz_artist_queries_also_search_exact_aliases() {
        assert_eq!(
            musicbrainz_artist_query_with_aliases("Fairuz"),
            r#"(Fairuz) OR alias:"Fairuz""#
        );
        assert_eq!(
            musicbrainz_artist_query_with_aliases("Cho Yong-pil"),
            r#"(Cho Yong-pil) OR alias:"Cho Yong-pil""#
        );
        for raw in [
            "artist:\"Fairuz\"",
            "Fairuz AND Zaki",
            "-Fairuz",
            "AC/DC",
            "a*",
            "",
        ] {
            assert_eq!(musicbrainz_artist_query_with_aliases(raw), raw);
        }
    }

    #[test]
    fn deezer_album_list_becomes_release_evidence() {
        let data = serde_json::json!({"data": [
            {"title": " Hello ", "release_date": "2013-03-01", "record_type": "album"},
            {"title": "Bounce", "release_date": "2013", "record_type": "single", "nb_tracks": 2},
            {"title": "", "release_date": "2000-01-01"},
            {"release_date": "2000-01-01"}
        ]});
        let rows = parse_deezer_release_evidence(&data);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].title.as_str(), rows[0].year, rows[0].single),
            ("Hello", Some(2013), false)
        );
        assert_eq!(
            (rows[1].year, rows[1].track_count, rows[1].single),
            (Some(2013), Some(2), true)
        );
    }

    #[test]
    fn reverse_artist_relationship_requires_exact_native_url_and_musicbrainz_identity() {
        let mbid = "a7f7df4a-77d8-4f12-8acd-5c60c93f4de8";
        let native = "https://music.youtube.com/channel/UCfWELfxrSN1ryuNWZtXqR3g";
        let mut data = serde_json::json!({"id": mbid, "relations": [
            {"type": "youtube music", "ended": false,
             "url": {"resource": "https://www.youtube.com/channel/UCfWELfxrSN1ryuNWZtXqR3g"}},
            {"type": "youtube music", "ended": false,
             "url": {"resource": "https://music.youtube.com/channel/UCjAFg9QWPzjRgFI7RpLVu_A"}},
            {"type": "youtube music", "ended": false,
             "url": {"resource": format!("{native}?t=1")}},
        ]});
        assert_eq!(
            exact_native_youtube_music_relation(&data, mbid, native),
            Some(false)
        );
        data["relations"][1]["url"]["resource"] = serde_json::json!(native);
        assert_eq!(
            exact_native_youtube_music_relation(&data, mbid, native),
            Some(true)
        );
        data["relations"][1]["ended"] = serde_json::json!(true);
        assert_eq!(
            exact_native_youtube_music_relation(&data, mbid, native),
            Some(false)
        );
        data["relations"][1]["ended"] = serde_json::json!(false);
        data["relations"][1]["type"] = serde_json::json!("youtube");
        assert_eq!(
            exact_native_youtube_music_relation(&data, mbid, native),
            Some(false)
        );
        assert_eq!(
            exact_native_youtube_music_relation(&data, "different", native),
            None
        );
    }

    #[test]
    fn release_page_completeness_requires_totals_and_every_distinct_row() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/macha-album-navigation.json"
        ))
        .unwrap();
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "d50b0808-1c23-43b2-b485-7248849268b2".into(),
        };
        let body = json!({"release-count":2,"releases":fixture["releases"]});
        let (items, more, raw, partial) = parse_musicbrainz_release_page(&body, 0, &artist);
        assert_eq!((items.len(), more, raw, partial), (2, false, 2, false));
        let mut paginated = body.clone();
        paginated["release-count"] = 3.into();
        let (_, more, _, partial) = parse_musicbrainz_release_page(&paginated, 0, &artist);
        assert!(more && !partial);
        let mut missing_count = body.clone();
        missing_count
            .as_object_mut()
            .unwrap()
            .remove("release-count");
        assert!(parse_musicbrainz_release_page(&missing_count, 0, &artist).3);
        let mut unknown_row = body.clone();
        unknown_row["release-count"] = 3.into();
        unknown_row["releases"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"not-a-release"}));
        let (items, more, raw, partial) = parse_musicbrainz_release_page(&unknown_row, 0, &artist);
        assert_eq!((items.len(), more, raw, partial), (2, false, 3, true));
        let mut duplicate = body.clone();
        duplicate["release-count"] = 3.into();
        duplicate["releases"]
            .as_array_mut()
            .unwrap()
            .push(fixture["releases"][0].clone());
        assert!(parse_musicbrainz_release_page(&duplicate, 0, &artist).3);
        assert!(
            parse_musicbrainz_release_page(&json!({"release-count":2,"releases":[]}), 0, &artist).3
        );
        assert!(parse_musicbrainz_release_page(&json!({"release-count":0}), 0, &artist).3);
        let mut missing_media_count = fixture["releases"][0].clone();
        missing_media_count["media"][0]
            .as_object_mut()
            .unwrap()
            .remove("track-count");
        assert_eq!(
            parse_musicbrainz_release(&missing_media_count, &artist)
                .unwrap()
                .track_count,
            None
        );
        missing_media_count["media"] = json!([]);
        assert_eq!(
            parse_musicbrainz_release(&missing_media_count, &artist)
                .unwrap()
                .track_count,
            None
        );
    }

    #[test]
    fn library_album_completeness_uses_loaded_media_and_detects_skipped_rows() {
        let mut data = json!({"title":"Album","media":[{"position":1,"track-count":2,"tracks":[{"position":1,"title":"One","recording":{"title":"One"}},{"position":2,"title":"Two","recording":{"title":"Two"}}]}]});
        let tracks = parse_musicbrainz_release_tracks(
            &data,
            "11111111-1111-4111-8111-111111111111",
            "https://musicbrainz.org/release-group/example",
            true,
            Some("Artist"),
        );
        let tracks = mark_library_album_snapshot(tracks, musicbrainz_album_track_count(&data));
        assert_eq!(tracks.len(), 2);
        assert_eq!(
            tracks[0].provenance["libraryAlbumSnapshot"]["complete"],
            true
        );
        data["media"][0]["tracks"][1]["title"] = json!("");
        data["media"][0]["tracks"][1]["recording"]["title"] = json!("");
        let partial = parse_musicbrainz_release_tracks(
            &data,
            "11111111-1111-4111-8111-111111111111",
            "https://musicbrainz.org/release-group/example",
            true,
            Some("Artist"),
        );
        let partial = mark_library_album_snapshot(partial, musicbrainz_album_track_count(&data));
        assert_eq!(partial.len(), 1);
        assert_eq!(
            partial[0].provenance["libraryAlbumSnapshot"]["complete"],
            false
        );
        assert_eq!(
            discogs_album_track_count(
                &json!({"tracklist":[{"type_":"heading"},{"title":"Suite","sub_tracks":[{"title":"Part one"},{"title":"Part two"}]}]})
            ),
            Some(2)
        );
    }

    #[test]
    fn library_url_links_only_merge_matching_entity_kinds_and_exact_editions() {
        use crate::storage::library::LibraryEntity;
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&dir.path().join("library.sqlite")).unwrap());
        let service = ArtistService::new(store.clone()).unwrap();
        let spotify = "aaaaaaaaaaaaaaaaaaaaaa";
        let mbid = "11111111-1111-4111-8111-111111111111";
        let artist: LibraryEntity = serde_json::from_value(
            json!({"kind":"artist","name":"Fixture","provider":"spotify","providerId":spotify}),
        )
        .unwrap();
        store.save_library_artist(artist).unwrap();
        service.record_library_url_links("artist","musicbrainz",mbid,&json!({"relations":[{"url":{"resource":format!("https://open.spotify.com/album/{spotify}")}}]}));
        assert!(store
            .library_entity_status(&format!("artist:ref:musicbrainz:{mbid}"))
            .unwrap()
            .is_none());
        service.record_library_url_links("artist","musicbrainz",mbid,&json!({"relations":[{"url":{"resource":format!("https://open.spotify.com/artist/{spotify}")}}]}));
        assert!(
            store
                .library_entity_status(&format!("artist:ref:musicbrainz:{mbid}"))
                .unwrap()
                .unwrap()
                .explicitly_saved
        );
        service.record_library_url_links("album","spotify",spotify,&json!({"relations":[{"url":{"resource":format!("https://musicbrainz.org/release-group/{mbid}")}}]}));
        let conn = rusqlite::Connection::open(dir.path().join("library.sqlite")).unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM library_entity_aliases WHERE kind='album'",
                [],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn oversized_provider_response_remains_usable_without_cache() {
        use axum::{routing::get, Json, Router};
        let app = Router::new().route("/large", get(|| async {
            Json(json!({"releases":[{"title":"Still available"}], "padding":"x".repeat(1024*1024)}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&temp.path().join("cache.sqlite")).unwrap());
        let service = ArtistService::new(store.clone()).unwrap();
        let result = service
            .get_json(
                "test.large",
                "page",
                Url::parse(&format!("http://{address}/large")).unwrap(),
                60,
                None,
            )
            .await
            .unwrap();
        assert_eq!(result["releases"][0]["title"], "Still available");
        assert!(store
            .get_provider_cache("test.large", "page")
            .unwrap()
            .is_none());
        server.abort();
    }

    #[test]
    fn edition_without_cover_uses_its_exact_release_group() {
        let edition = "4de779b6-75f4-4041-9cde-70a60ea21a89";
        let group = "2c50bbe3-b000-4b28-a80f-e55b022757b9";
        let raw = json!({"cover-art-archive":{"front":false},"release-group":{"id":group}});
        assert_eq!(
            musicbrainz_artwork_urls(&raw, "release", edition),
            vec![format!(
                "https://coverartarchive.org/release-group/{group}/front-250"
            )]
        );
        let raw = json!({"cover-art-archive":{"front":true},"release-group":{"id":group}});
        assert_eq!(musicbrainz_artwork_urls(&raw, "release", edition).len(), 2);
        assert!(musicbrainz_artwork_urls(&raw, "release", edition)[0].contains(edition));
    }

    #[test]
    fn source_options_keep_one_entry_per_source_and_skip_blanks() {
        let mut bios = Vec::new();
        push_biography_option(
            &mut bios,
            "wikipedia",
            Some("Text".into()),
            Some("https://w".into()),
        );
        push_biography_option(&mut bios, "wikipedia", Some("Other".into()), None);
        push_biography_option(&mut bios, "discogs", Some("  ".into()), None);
        push_biography_option(&mut bios, "lastfm", None, None);
        assert_eq!(bios.len(), 1);
        assert_eq!(bios[0].text, "Text");
        assert_eq!(bios[0].url.as_deref(), Some("https://w"));
        let mut images = Vec::new();
        push_image_option(&mut images, "discogs", Some("https://i/1".into()));
        push_image_option(&mut images, "discogs", Some("https://i/2".into()));
        push_image_option(&mut images, "lastfm", Some(String::new()));
        push_image_option(&mut images, "wikimedia", None);
        assert_eq!(
            images,
            vec![ArtistImageOption {
                source: "discogs".into(),
                url: "https://i/1".into()
            }]
        );
    }

    #[test]
    fn fill_biography_keeps_existing_text_and_skips_blank_fallbacks() {
        let mut biography = Some("Wikipedia text".to_owned());
        let mut source = Some("Wikipedia".to_owned());
        fill_biography(
            &mut biography,
            &mut source,
            Some("Discogs text".into()),
            "Discogs",
        );
        assert_eq!(biography.as_deref(), Some("Wikipedia text"));
        assert_eq!(source.as_deref(), Some("Wikipedia"));

        let mut biography = None;
        let mut source = None;
        fill_biography(&mut biography, &mut source, Some("  ".into()), "Discogs");
        assert!(biography.is_none() && source.is_none());
        fill_biography(
            &mut biography,
            &mut source,
            Some("Discogs text".into()),
            "Discogs",
        );
        assert_eq!(biography.as_deref(), Some("Discogs text"));
        assert_eq!(source.as_deref(), Some("Discogs"));
    }

    #[test]
    fn wikipedia_biography_requires_matching_entity_and_article() {
        assert_eq!(
            wikipedia_summary_url("Ghazi Abdel Baki").unwrap().as_str(),
            "https://en.wikipedia.org/api/rest_v1/page/summary/Ghazi%20Abdel%20Baki"
        );
        assert_eq!(
            wikipedia_summary_url("Artist/Name").unwrap().as_str(),
            "https://en.wikipedia.org/api/rest_v1/page/summary/Artist%2FName"
        );
        let entity = json!({"entities":{"Q42":{"id":"Q42","sitelinks":{"enwiki":{"title":"Example artist"}}}}});
        assert_eq!(
            wikipedia_sitelink("Q42", &entity).as_deref(),
            Some("Example artist")
        );
        assert!(wikipedia_sitelink("Q43", &entity).is_none());
        let summary = json!({"wikibase_item":"Q42","type":"standard","extract":"An artist.","content_urls":{"desktop":{"page":"https://en.wikipedia.org/wiki/Example_artist"}}});
        assert!(wikipedia_summary("Q42", &summary).is_some());
        assert!(wikipedia_summary("Q43", &summary).is_none());
        let mut disambiguation = summary.clone();
        disambiguation["type"] = json!("disambiguation");
        assert!(wikipedia_summary("Q42", &disambiguation).is_none());
        let mut wrong_host = summary;
        wrong_host["content_urls"]["desktop"]["page"] =
            json!("https://en.wikipedia.org.evil.test/wiki/Example");
        assert!(wikipedia_summary("Q42", &wrong_host).is_none());
    }

    #[test]
    fn portraits_require_exact_wikidata_link_and_supported_non_deprecated_media() {
        assert_eq!(
            wikidata_item_id("https://www.wikidata.org/wiki/Q123"),
            Some("Q123".into())
        );
        for url in [
            "https://wikidata.org.evil/wiki/Q123",
            "https://www.wikidata.org/wiki/Q123?x=1",
            "https://www.wikidata.org/wiki/artist",
            "https://user@www.wikidata.org/wiki/Q123",
        ] {
            assert!(wikidata_item_id(url).is_none());
        }
        let mut raw = json!({"entities":{"Q123":{"id":"Q123","claims":{"P18":[{"rank":"normal","mainsnak":{"snaktype":"value","datatype":"commonsMedia","datavalue":{"value":"Artist portrait.jpg"}}}]}}}});
        let (image, source) = wikidata_portrait_urls("Q123", &raw).unwrap();
        assert!(image.starts_with("https://commons.wikimedia.org/wiki/Special:FilePath/"));
        assert!(image.ends_with("?width=300"));
        assert!(source.contains("Artist%20portrait.jpg"));
        assert!(wikidata_portrait_urls("Q999", &raw).is_none());
        raw["entities"]["Q123"]["claims"]["P18"][0]["rank"] = json!("deprecated");
        assert!(wikidata_portrait_urls("Q123", &raw).is_none());
    }
    use super::*;

    #[test]
    fn discogs_biography_refs_are_unique_ordered_and_capped() {
        assert_eq!(
            discogs_profile_refs(
                "[a=Matthieu Chedid] [m=1161996] [M=3830298] [m1161996] [r=5] [a=123] [m=]",
                12
            ),
            vec![
                ('m', "1161996".into()),
                ('m', "3830298".into()),
                ('r', "5".into())
            ]
        );
        let text = "Married to [a104680] (1973), see [R5], [m7], [l9], [a104680] again, [url=x]y[/url], [a=Name], [a12x], [a].";
        assert_eq!(
            discogs_profile_refs(text, 12),
            vec![
                ('a', "104680".to_owned()),
                ('r', "5".to_owned()),
                ('m', "7".to_owned()),
                ('l', "9".to_owned())
            ]
        );
        let many = (1..=30).map(|n| format!("[a{n}]")).collect::<String>();
        let capped = discogs_profile_refs(&many, DISCOGS_BIOGRAPHY_REFERENCE_CAP);
        assert_eq!(capped.len(), 12);
        assert_eq!(capped[11], ('a', "12".to_owned()));
        assert!(discogs_profile_refs("[a", 12).is_empty());
        assert!(discogs_profile_refs("[a1", 12).is_empty());
        assert!(discogs_profile_refs("caf\u{e9} [a5] \u{2603}[", 12).len() == 1);
    }

    #[test]
    fn discogs_display_names_drop_numeric_suffix_only() {
        assert_eq!(clean_discogs_display_name("Herb Alpert (2)"), "Herb Alpert");
        assert_eq!(clean_discogs_display_name("Boy (3) Band"), "Boy (3) Band");
        assert_eq!(clean_discogs_display_name("Sade (live)"), "Sade (live)");
        assert_eq!(clean_discogs_display_name(" Lani Hall "), "Lani Hall");
    }

    #[test]
    fn embedded_discogs_names_cover_self_members_groups_and_aliases() {
        let data = json!({
            "id": 35022, "name": "Herb Alpert",
            "members": [{"id": 1, "name": "Member One (2)", "active": true}],
            "groups": [{"id": 2, "name": "Tijuana Brass"}],
            "aliases": [{"id": 3, "name": "Dick Holler"}, {"name": "No id"}]
        });
        let names = embedded_discogs_names(&data);
        assert_eq!(names.get("a35022").map(String::as_str), Some("Herb Alpert"));
        assert_eq!(names.get("a1").map(String::as_str), Some("Member One"));
        assert_eq!(names.get("a2").map(String::as_str), Some("Tijuana Brass"));
        assert_eq!(names.get("a3").map(String::as_str), Some("Dick Holler"));
        assert_eq!(names.len(), 4);
    }

    #[test]
    fn cache_only_biography_fill_uses_embedded_and_cached_names_without_network() {
        let data = json!({"id": 1, "name": "Self", "groups": [{"id": 2, "name": "Group (2)"}]});
        let text = "[a2] with [a9], [r5], [l7] and [m8].";
        let (resolved, pending) =
            fill_discogs_biography_entities(text, &data, |namespace, id| match (namespace, id) {
                ("artists.entity.discogs.artist", "9") => {
                    Some(json!({"name": "Cached Artist (3)"}))
                }
                ("artists.entity.discogs.release", "5") => Some(json!({"title": "Cached Release"})),
                ("artists.entity.discogs.label", "7") => Some(json!({"unresolved": true})),
                _ => None,
            });
        assert_eq!(resolved.get("a2").map(String::as_str), Some("Group"));
        assert_eq!(
            resolved.get("a9").map(String::as_str),
            Some("Cached Artist")
        );
        assert_eq!(
            resolved.get("r5").map(String::as_str),
            Some("Cached Release")
        );
        assert_eq!(resolved.len(), 3);
        assert_eq!(pending, vec![('l', "7".to_owned()), ('m', "8".to_owned())]);
    }

    #[tokio::test]
    async fn biography_entity_resolution_works_without_a_discogs_token() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&dir.path().join("library.sqlite")).unwrap());
        let service = ArtistService::new(store.clone()).unwrap();
        store
            .set_provider_cache(
                "artists.profile.discogs",
                "35022",
                &json!({"id": 35022, "name": "Fixture", "profile": "Married to [a104680]."}),
                60,
            )
            .unwrap();
        store
            .set_provider_cache(
                "artists.entity.discogs.artist",
                "104680",
                &json!({"name": "Lani Hall"}),
                60,
            )
            .unwrap();
        let names = service
            .resolve_artist_biography_entities("35022", &ArtistCredentials::default())
            .await
            .unwrap();
        assert_eq!(names.get("a104680").map(String::as_str), Some("Lani Hall"));
    }

    #[tokio::test]
    async fn lidarr_release_group_reuses_validated_response_and_searches_in_parallel() {
        use axum::{routing::get, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::Barrier;

        const GROUP: &str = "00000000-0000-4000-8000-000000000001";
        let album_calls = Arc::new(AtomicUsize::new(0));
        let calls = album_calls.clone();
        // Concurrency is asserted structurally: the Lidarr and Discogs search handlers both
        // wait on one two-party barrier, so the search can only finish when both requests
        // are in flight at the same time.  No wall-clock measurement is involved.
        let both_requests = Arc::new(Barrier::new(2));
        let lidarr_barrier = both_requests.clone();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let lidarr_flight = (in_flight.clone(), max_in_flight.clone());
        let discogs_flight = (in_flight.clone(), max_in_flight.clone());
        let app = Router::new()
            .route("/lidarr/album/{id}", get(move || {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    Json(json!({
                        "id": GROUP, "title": "Fixture Album",
                        "artistid": "00000000-0000-4000-8000-000000000002",
                        "artists": [{"id":"00000000-0000-4000-8000-000000000002","artistname":"Artist","links":[]}],
                        "Releases": [{"Id":"00000000-0000-4000-8000-000000000003","Status":"Official",
                            "ReleaseDate":"2020-01-01","TrackCount":1,"Media":[{"Position":1}],
                            "Tracks":[{"Id":"00000000-0000-4000-8000-000000000004",
                                "RecordingId":"00000000-0000-4000-8000-000000000005",
                                "ArtistId":"00000000-0000-4000-8000-000000000002",
                                "TrackName":"Song","MediumNumber":1,"TrackPosition":1}]}]
                    }))
                }
            }))
            .route("/lidarr/search/album", get(move || {
                let barrier = lidarr_barrier.clone();
                let (in_flight, max_in_flight) = lidarr_flight.clone();
                async move {
                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max_in_flight.fetch_max(now, Ordering::SeqCst);
                    barrier.wait().await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    Json(json!([{"id":GROUP,"title":"Fixture Album",
                        "artistid":"00000000-0000-4000-8000-000000000002",
                        "artists":[{"id":"00000000-0000-4000-8000-000000000002","artistname":"Artist","links":[]}]}]))
                }
            }))
            // A failed Lidarr request falls back to MusicBrainz. Keep that
            // request local without letting it satisfy the two-party barrier.
            .route("/ws/2/release-group", get(|| async {
                Json(json!({"count":1,"release-groups":[{"id":GROUP,"title":"Fixture Album",
                    "artist-credit":[{"name":"Artist","artist":{"id":"00000000-0000-4000-8000-000000000002","name":"Artist"}}]}]}))
            }))
            .route("/database/search", get(move || {
                let barrier = both_requests.clone();
                let (in_flight, max_in_flight) = discogs_flight.clone();
                async move {
                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max_in_flight.fetch_max(now, Ordering::SeqCst);
                    barrier.wait().await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    Json(json!({"results":[],"pagination":{"pages":1}}))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&temp.path().join("lidarr.sqlite")).unwrap());
        let mut service = ArtistService::new(store).unwrap();
        // The production client times out after 20 s; the fixture's own timeout must exceed
        // the deadlock guard below so a long scheduling stall cannot fail it spuriously.
        service.client = Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        service.endpoints.lidarr = format!("http://{address}/lidarr/");
        service.endpoints.discogs = format!("http://{address}");
        let cold = service.lidarr_release_group(GROUP).await.unwrap();
        let warm = service.lidarr_release_group(GROUP).await.unwrap();
        assert_eq!(cold, warm);
        // The second call is served from the validated cache: one upstream request total.
        assert_eq!(album_calls.load(Ordering::Relaxed), 1);
        let credentials = ArtistCredentials {
            discogs_token: Some("fixture".into()),
            ..ArtistCredentials::default()
        };
        let page = tokio::time::timeout(
            // Only a deadlock guard: serialized requests never pass the barrier, so a
            // generous bound cannot hide a regression and load cannot trip it.
            Duration::from_secs(120),
            service.search_album_candidates("concurrent candidate", &credentials),
        )
        .await
        .expect("both independent requests must be admitted together")
        .unwrap();
        assert_eq!(page.items.len(), 1);
        assert!(
            max_in_flight.load(Ordering::SeqCst) >= 2,
            "Lidarr and Discogs searches must have been in flight together"
        );
        server.abort();
    }

    #[tokio::test]
    async fn album_search_routes_complete_aggregate_and_reuses_warm_musicbrainz() {
        use axum::{extract::Query, routing::get, Json, Router};
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let lidarr_calls = Arc::new(AtomicUsize::new(0));
        let observed_lidarr = lidarr_calls.clone();
        let observed_artist_lidarr = lidarr_calls.clone();
        let mb_calls = Arc::new(AtomicUsize::new(0));
        let observed_mb = mb_calls.clone();
        let app = Router::new()
            .route("/lidarr/search/album", get(move |Query(query): Query<HashMap<String, String>>| {
                let calls = observed_lidarr.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    if query.get("query").map(String::as_str) == Some("candidate") {
                        Json(json!([{"id":"00000000-0000-4000-8000-000000000011","title":"Fixture Album","artistid":"00000000-0000-4000-8000-000000000012","artists":[{"id":"00000000-0000-4000-8000-000000000012","artistname":"Artist","links":[]}]}]))
                    } else { Json(json!([])) }
                }
            }))
            .route("/lidarr/search/artist", get(move || {
                let calls = observed_artist_lidarr.clone();
                async move { calls.fetch_add(1, Ordering::SeqCst); Json(json!([])) }
            }))
            .route("/ws/2/release-group", get(move || {
                let calls = observed_mb.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"count":26,"release-groups":[{"id":"00000000-0000-4000-8000-000000000011","title":"Fixture Album","artist-credit":[{"name":"Artist","artist":{"id":"00000000-0000-4000-8000-000000000012","name":"Artist"}}]}]}))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("search-routing.sqlite")).unwrap(),
        );
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        service.endpoints.lidarr = format!("http://{address}/lidarr/");
        let credentials = ArtistCredentials::default();
        let aggregate = service
            .search_albums("aggregate", 1, &credentials)
            .await
            .unwrap();
        assert_eq!(aggregate.items.len(), 1);
        assert_eq!(aggregate.next_page, Some(2));
        assert_eq!(lidarr_calls.load(Ordering::SeqCst), 0);
        let candidate = service
            .search_album_candidates("candidate", &credentials)
            .await
            .unwrap();
        assert_eq!(candidate.items.len(), 1);
        assert_eq!(candidate.next_page, Some(2)); // Lidarr cannot prove completeness.
        assert_eq!(lidarr_calls.load(Ordering::SeqCst), 1);
        assert_eq!(mb_calls.load(Ordering::SeqCst), 1);
        let cached_candidate = service
            .search_album_candidates("candidate", &credentials)
            .await
            .unwrap();
        assert_eq!(cached_candidate.items.len(), 1);
        assert_eq!(cached_candidate.next_page, Some(2));
        assert_eq!(lidarr_calls.load(Ordering::SeqCst), 1);
        let fallback = service
            .search_album_candidates("fallback", &credentials)
            .await
            .unwrap();
        assert_eq!(fallback.next_page, Some(2));
        // This fallback populated the same key consumed by the warm shortcut.
        assert!(store
            .get_provider_cache(MUSICBRAINZ_RELEASE_GROUP_SEARCH_CACHE, "v2:fallback:1")
            .unwrap()
            .is_some());
        assert_eq!(lidarr_calls.load(Ordering::SeqCst), 2);
        let warm = service
            .search_album_candidates("fallback", &credentials)
            .await
            .unwrap();
        assert_eq!(warm.next_page, Some(2));
        assert_eq!(lidarr_calls.load(Ordering::SeqCst), 2);
        assert_eq!(mb_calls.load(Ordering::SeqCst), 2);
        let scoped = service
            .search_albums_for("musicbrainz", "scoped", 1, &credentials)
            .await
            .unwrap();
        assert_eq!(scoped.next_page, Some(2));
        assert_eq!(lidarr_calls.load(Ordering::SeqCst), 3);
        store.set_provider_cache("artists.search.musicbrainz", "artist:1:25", &json!({"count":1,"artists":[{"id":"00000000-0000-4000-8000-000000000012","name":"Artist"}]}), 3600).unwrap();
        let artists = service
            .search_artists_for("musicbrainz", "artist", 1, 25, &credentials)
            .await
            .unwrap();
        assert_eq!(artists.results.len(), 1);
        assert_eq!(lidarr_calls.load(Ordering::SeqCst), 3);
        server.abort();
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn fresh_public_discogs_release_uses_optional_auth() {
        use axum::{http::HeaderMap, routing::get, Json, Router};

        let seen = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let capture = seen.clone();
        let app = Router::new().route(
            "/releases/{id}",
            get(move |headers: HeaderMap| {
                let capture = capture.clone();
                async move {
                    let authorization = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    capture.lock().unwrap().push(authorization);
                    Json(json!({"id":38549214,"title":"PROLIFIC"}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("discogs-public.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.endpoints.discogs = format!("http://{address}");
        let (_stop, cancel) = tokio::sync::watch::channel(false);

        let anonymous = service
            .fresh_discogs_release_for_playback(
                "38549214",
                None,
                cancel.clone(),
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(anonymous["id"], 38549214);
        let authenticated = service
            .fresh_discogs_release_for_playback(
                "38549214",
                Some("unit-test-token"),
                cancel,
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(authenticated["id"], 38549214);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![None, Some("Discogs token=unit-test-token".to_owned())]
        );
        server.abort();
    }

    #[test]
    fn monochrome_artist_release_and_track_adapters_keep_provider_identity_and_catalog_only_semantics(
    ) {
        let artist = parse_monochrome_artist(&json!({"artistId":"123456789012345678","displayName":"Nipsey Hussle","artwork":"https://cdn.example/artist.jpg"})).unwrap();
        assert_eq!(
            artist.artist,
            ArtistRef {
                provider: "monochrome".into(),
                id: "123456789012345678".into()
            }
        );
        assert_eq!(artist.name, "Nipsey Hussle");
        let release = parse_monochrome_release(&json!({
            "releaseId":"223456789012345678","title":"Victory Lap","releaseDate":"2018-02-16",
            "artists":[{"artistId":"123456789012345678","displayName":"Nipsey Hussle"}],
            "artwork":"https://cdn.example/cover.jpg","numberOfTracks":14
        }))
        .unwrap();
        assert_eq!(release.release.provider, "monochrome");
        assert_eq!(release.release.id, "223456789012345678");
        assert_eq!(
            release.credits[0].artist.as_ref().unwrap().id,
            artist.artist.id
        );
        let tracks = parse_monochrome_release_tracks(
            &json!({"tracks":[{"trackId":"323456789012345678","title":"Rap Niggas","duration":217000,"trackNumber":1,"isrc":"USUM71800501"}]}),
            Some(&artist.artist),
            &release,
        );
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].provider, "catalog");
        assert_eq!(tracks[0].provider_id, "monochrome:323456789012345678");
        assert_eq!(tracks[0].id, "catalog:monochrome:323456789012345678");
        assert_eq!(tracks[0].duration_seconds, Some(217.0));
        assert_eq!(tracks[0].provenance["catalogProvider"], "monochrome");
        assert_eq!(tracks[0].provenance["audioAvailability"], "not asserted");
        assert_eq!(
            tracks[0].source_url,
            "https://tracks.monochrome.st/track/323456789012345678"
        );
        assert_eq!(tracks[0].artist, "Nipsey Hussle");
        assert!(crate::monochrome::validate_url(&tracks[0].source_url).is_ok());
        assert!(parse_monochrome_artist(&json!({"id":"../unsafe","name":"bad"})).is_none());
        assert!(validate_artist_ref(&ArtistRef {
            provider: "monochrome".into(),
            id: "../unsafe".into()
        })
        .is_err());
    }

    #[test]
    fn monochrome_classical_compilation_tracks_keep_per_track_credits_and_direct_audio() {
        // "'Allegro' - Berlin Philharmoniker plays Bach, Beethoven & Mozart":
        // release-level credits list every composer and the orchestra.
        let release = parse_monochrome_release(&json!({
            "releaseId":"223456789012345679","title":"'Allegro' - Berlin Philharmoniker plays Bach, Beethoven & Mozart",
            "releaseDate":"2025-01-01",
            "artists":[
                {"artistId":"100000000000000001","displayName":"Johann Sebastian Bach"},
                {"artistId":"100000000000000002","displayName":"Ludwig van Beethoven"},
                {"artistId":"100000000000000003","displayName":"Wolfgang Amadeus Mozart"},
                {"artistId":"100000000000000004","displayName":"Berliner Philharmoniker"}
            ],
            "numberOfTracks":80
        }))
        .unwrap();
        let artist = release.credits[3].artist.clone().unwrap();
        let tracks = parse_monochrome_release_tracks(
            &json!({"tracks":[
                {"trackId":"323456789012345679","title":"Brandenburg Concerto No. 3 in G Major, BWV 1048: I. Allegro","duration":352000,"trackNumber":1,
                 "artists":[{"artistId":"100000000000000001","displayName":"Johann Sebastian Bach"},{"artistId":"100000000000000004","displayName":"Berliner Philharmoniker"},{"displayName":"Herbert von Karajan"}]},
                {"trackId":"323456789012345680","title":"Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio","duration":447000,"trackNumber":2,
                 "artistNames":["Ludwig van Beethoven","Berliner Philharmoniker"],"artistIds":["100000000000000002","100000000000000004"]},
                {"trackId":"short-id","title":"Eine kleine Nachtmusik, K. 525: I. Allegro","duration":350000,"trackNumber":3}
            ]}),
            Some(&artist),
            &release,
        );
        assert_eq!(tracks.len(), 3);
        assert_eq!(
            tracks[0].artist,
            "Johann Sebastian Bach, Berliner Philharmoniker, Herbert von Karajan"
        );
        assert_eq!(
            tracks[1].artist,
            "Ludwig van Beethoven, Berliner Philharmoniker"
        );
        assert_eq!(
            tracks[1].provenance["artistCredits"][0]["artist"]["id"],
            "100000000000000002"
        );
        assert!(tracks[0]
            .album_artist
            .as_deref()
            .unwrap()
            .contains("Wolfgang Amadeus Mozart"));
        for track in &tracks[..2] {
            assert!(!track.artist.contains("Mozart"));
            assert!(crate::monochrome::validate_url(&track.source_url).is_ok());
        }
        // No per-track credits and no numeric track ID: release fallbacks.
        assert_eq!(
            tracks[2].artist,
            "Johann Sebastian Bach, Ludwig van Beethoven, Wolfgang Amadeus Mozart, Berliner Philharmoniker"
        );
        assert_eq!(
            tracks[2].source_url,
            "https://tracks.monochrome.st/releases/223456789012345679"
        );
    }

    #[tokio::test]
    async fn monochrome_search_artist_discography_and_release_tracklist_share_catalog_browse_flow()
    {
        use axum::{
            extract::{Path, Query},
            routing::get,
            Json, Router,
        };
        use std::collections::HashMap;
        async fn search(
            Path(kind): Path<String>,
            Query(params): Query<HashMap<String, String>>,
        ) -> Json<Value> {
            assert!(!params.contains_key("offset"));
            if kind == "artists" {
                Json(
                    json!({"artists":[{"artistId":"123456789012345678","displayName":"Nipsey Hussle"}]}),
                )
            } else {
                Json(
                    json!({"releases":[{"releaseId":"223456789012345678","title":"Victory Lap","artists":[{"artistId":"123456789012345678","displayName":"Nipsey Hussle"}]}]}),
                )
            }
        }
        async fn artist(Path(_id): Path<String>) -> Json<Value> {
            Json(json!({
                "artist":{"artistId":"123456789012345678","displayName":"Nipsey Hussle"},
                "albums":[{"releaseId":"223456789012345678","title":"Victory Lap","releaseType":"ALBUM","artists":[{"artistId":"123456789012345678","displayName":"Nipsey Hussle"}]}],
                "releases":[{"releaseId":"223456789012345678","title":"Victory Lap","releaseType":"ALBUM","artists":[{"artistId":"123456789012345678","displayName":"Nipsey Hussle"}]}]
            }))
        }
        async fn release(Path(_id): Path<String>) -> Json<Value> {
            Json(
                json!({"release":{"releaseId":"223456789012345678","title":"Victory Lap","tracks":[{"trackId":"323456789012345678","title":"Rap Niggas","duration":217000,"trackNumber":1}]}}),
            )
        }
        let app = Router::new()
            .route("/search/{kind}", get(search))
            .route("/artists/{id}", get(artist))
            .route("/releases/{id}", get(release));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("monochrome-artist-browse.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.endpoints.monochrome = format!("http://{address}");
        let credentials = ArtistCredentials::default();

        let artists = service
            .search_artists_for("monochrome", "Nipsey Hussle", 1, 20, &credentials)
            .await
            .unwrap();
        assert_eq!(artists.results[0].artist.provider, "monochrome");
        assert!(!artists.has_more);
        let albums = service
            .search_albums_for("monochrome", "Victory Lap", 1, &credentials)
            .await
            .unwrap();
        let release = albums.items[0].clone();
        assert_eq!(
            release.credits[0].artist.as_ref().unwrap().id,
            artists.results[0].artist.id
        );
        let profile = service
            .get_artist_profile(&artists.results[0].artist, &credentials)
            .await
            .unwrap();
        assert_eq!(profile.releases.items.len(), 1);
        let profile_json = serde_json::to_value(profile).unwrap();
        assert!(profile_json.get("beginArea").is_none());
        assert!(profile_json.get("associatedArea").is_none());
        let discography = service
            .get_artist_releases(&artists.results[0].artist, None, &credentials)
            .await
            .unwrap();
        assert_eq!(discography.items.len(), 1);
        let mut forged = release.clone();
        forged.title = "Forged title".into();
        forged.release_date = Some("1900-01-01".into());
        forged.artwork_urls = vec!["https://example.test/forged.jpg".into()];
        forged.credits[0].name = "Forged artist".into();
        let tracks = service
            .get_release_tracks(&forged, &artists.results[0].artist, &credentials)
            .await
            .unwrap();
        assert_eq!(tracks.len(), 1);
        let shown = serde_json::to_string(&tracks).unwrap();
        assert!(
            !shown.contains("Forged") && !shown.contains("forged"),
            "{shown}"
        );
        assert_eq!(tracks[0].album.as_deref(), Some("Victory Lap"));
        assert_eq!(tracks[0].id, "catalog:monochrome:323456789012345678");
        assert_eq!(tracks[0].provider_id, "monochrome:323456789012345678");
        assert_eq!(tracks[0].provider, "catalog");
        assert_eq!(store.save_track(&tracks[0]).unwrap().id, tracks[0].id);
        server.abort();
    }

    #[test]
    fn a_guests_request_names_no_artist_for_a_release() {
        let artist = ArtistRef {
            provider: "discogs".into(),
            id: "1".into(),
        };
        let release: ArtistReleaseRef = serde_json::from_value(json!({
            "release":{"provider":"discogs","id":"2"},"title":"Album","sourceUrl":"",
            "credits":[{"name":"Typed by the caller","artist":artist,"role":"artist","sourceUrl":""}]
        }))
        .unwrap();
        assert_eq!(
            selected_artist_name_for_release(&release, &artist).as_deref(),
            Some("Typed by the caller")
        );
        burrata_store::storage::GUEST_CALLER.sync_scope(Default::default(), || {
            assert_eq!(selected_artist_name_for_release(&release, &artist), None);
        });
    }

    #[tokio::test]
    async fn cached_artist_profile_keeps_begin_and_associated_areas_as_exact_optional_fields() {
        const ARTIST: &str = "00000000-0000-4000-8000-000000000041";
        const CITY: &str = "00000000-0000-4000-8000-000000000042";
        const COUNTRY: &str = "00000000-0000-4000-8000-000000000043";
        const OTHER_ARTIST: &str = "00000000-0000-4000-8000-000000000044";
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.set_musicbrainz_endpoint_for_test("http://127.0.0.1:1/ws/2".into());
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: ARTIST.into(),
        };
        store
            .set_provider_cache(
                "artists.discography.musicbrainz.v2",
                &format!("{ARTIST}:0"),
                &json!({"release-group-count":0,"release-groups":[]}),
                PROFILE_TTL,
            )
            .unwrap();
        let fixture = json!({
            "id":ARTIST,"name":"Fixture Artist","type":"Person","country":"PT",
            "begin-area":{"id":CITY,"name":"Fixture City","type":"City"},
            "area":{"id":COUNTRY,"name":"Fixture Country","type":"Country","iso-3166-1-codes":["PT"]},
            "end-area":{"id":OTHER_ARTIST,"name":"Unrelated End Area"}
        });
        let credentials = ArtistCredentials::default();
        for (artist_id, artist_type, begin_id, has_begin, has_association) in [
            (ARTIST, "Person", CITY, true, true),
            (ARTIST, "Group", "invalid-area-id", false, true),
            (OTHER_ARTIST, "Person", CITY, false, false),
            (ARTIST, "Group", "invalid-area-id", false, false),
        ] {
            let mut data = fixture.clone();
            data["id"] = json!(artist_id);
            data["type"] = json!(artist_type);
            data["begin-area"]["id"] = json!(begin_id);
            if artist_id == ARTIST && !has_association {
                data["area"] = Value::Null;
            }
            store
                .set_provider_cache("artists.profile.musicbrainz", ARTIST, &data, PROFILE_TTL)
                .unwrap();
            let profile = service
                .get_artist_profile_read_only(&artist, &credentials)
                .await
                .unwrap();
            let wire = serde_json::to_value(profile).unwrap();
            assert_eq!(wire["artist"]["artistType"], artist_type);
            assert_eq!(wire.get("beginArea").is_some(), has_begin);
            assert_eq!(wire.get("associatedArea").is_some(), has_association);
            if has_begin {
                assert_eq!(wire["beginArea"]["mbid"], CITY);
                assert_eq!(wire["beginArea"]["name"], "Fixture City");
            }
            if has_association {
                assert_eq!(wire["associatedArea"]["mbid"], COUNTRY);
                assert_eq!(wire["associatedArea"]["countryCode"], "PT");
            }
            let restored: ArtistProfile = serde_json::from_value(wire).unwrap();
            assert_eq!(restored.begin_area.is_some(), has_begin);
            assert_eq!(restored.associated_area.is_some(), has_association);
        }
    }

    #[tokio::test]
    async fn exact_recording_credits_verify_the_musicbrainz_id_and_reuse_the_cache() {
        use axum::{extract::Query, routing::get, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        const RECORDING: &str = "00000000-0000-4000-8000-000000000021";
        const CONDUCTOR: &str = "00000000-0000-4000-8000-000000000022";
        const OTHER: &str = "00000000-0000-4000-8000-000000000023";
        let requests = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        let app = Router::new().route(
            "/recording/{id}",
            get(
                move |Query(query): Query<std::collections::HashMap<String, String>>| async move {
                    observed.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(query["inc"], "artist-rels+work-rels+work-level-rels");
                    Json(json!({
                        "id": RECORDING, "title": "Concerto movement", "relations": [{
                            "type": "conductor", "target-type": "artist",
                            "artist": {"id": CONDUCTOR, "name": "The Conductor"},
                        }],
                    }))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("exact-recording.sqlite")).unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}");

        let credits = service
            .musicbrainz_recording_credits(RECORDING)
            .await
            .unwrap();
        assert_eq!(credits["recordingRelations"][0]["artist"]["id"], CONDUCTOR);
        assert!(credits["classicalWork"].is_null());
        assert_eq!(
            service
                .musicbrainz_recording_credits(RECORDING)
                .await
                .unwrap(),
            credits
        );
        assert_eq!(requests.load(Ordering::Relaxed), 1);
        assert!(service.musicbrainz_recording_credits(OTHER).await.is_err());
        assert!(service
            .musicbrainz_recording_credits("../release")
            .await
            .is_err());
        assert_eq!(requests.load(Ordering::Relaxed), 2);
        server.abort();
    }

    fn assert_tracks_round_trip(tracks: &[Track]) {
        let temp = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&temp.path().join("catalog-track-roundtrip.sqlite"))
                .unwrap();
        for track in tracks {
            assert_eq!(
                track.id,
                format!("{}:{}", track.provider, track.provider_id)
            );
            let saved = store.save_track(track).unwrap();
            assert_eq!(saved.id, track.id);
            let loaded = store.get_track(&track.id).unwrap().unwrap();
            assert_eq!(loaded.provider_id, track.provider_id);
            assert_eq!(loaded.title, track.title);
            if let Some(occurrence_credits) = track.provenance.get("releaseTrackArtistCredits") {
                assert_eq!(
                    &loaded.provenance["releaseTrackArtistCredits"],
                    occurrence_credits
                );
                assert_eq!(
                    loaded.provenance["artistCredits"],
                    track.provenance["artistCredits"]
                );
            }
        }
    }

    #[test]
    fn search_parsers_keep_provider_ids_and_disambiguation_separate() {
        let mb = parse_musicbrainz_artist(&json!({
            "id":"00000000-0000-4000-8000-000000000001", "name":"Pulse",
            "disambiguation":"Swedish electronic group", "score":93,
            "life-span":{"begin":"1994"}, "country":"SE"
        }))
        .unwrap();
        let discogs = parse_discogs_artist(&json!({
            "id":123,"title":"Pulse","thumb":"https://i.discogs.com/artist-portrait.jpeg"
        }))
        .unwrap();
        assert_ne!(mb.artist, discogs.artist);
        assert_eq!(
            mb.disambiguation.as_deref(),
            Some("Swedish electronic group")
        );
        assert_eq!(mb.begin_date.as_deref(), Some("1994"));
        assert_eq!(discogs.artist.provider, "discogs");
        assert_eq!(
            discogs.image_url.as_deref(),
            Some("https://i.discogs.com/artist-portrait.jpeg")
        );
        let placeholder = parse_discogs_artist(&json!({
            "id":123,"title":"Pulse", "cover_image":"https://st.discogs.com/default-artist.gif"
        }))
        .unwrap();
        assert!(placeholder.image_url.is_none());
    }

    #[test]
    fn musicbrainz_album_query_searches_titles_and_artists_as_literal_text() {
        assert_eq!(
            musicbrainz_release_group_search_query("Nipsey Hussle"),
            "releasegroup:\"Nipsey Hussle\" OR artist:\"Nipsey Hussle\" OR artistname:\"Nipsey Hussle\""
        );
        let combined = musicbrainz_release_group_search_query("Kendrick Lamar good kid");
        assert!(combined.contains("(artistname:\"Kendrick Lamar\" AND releasegroup:\"good kid\")"));
        assert!(combined.contains("(releasegroup:\"Kendrick Lamar\" AND artistname:\"good kid\")"));
        let injected = musicbrainz_release_group_search_query("Nipsey\" OR artist:*");
        assert!(injected.contains("Nipsey\\\" OR artist\\:\\*"));
        assert!(!injected.contains("OR artist:*\""));
    }

    #[tokio::test]
    async fn discovery_recording_search_retries_musicbrainz_unavailable_and_caches_the_page() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for (status, body) in [
                ("503 Service Unavailable", ""),
                (
                    "200 OK",
                    r#"{"count":21,"recordings":[{"title":"Fixture Concerto"}]}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).await.unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                let path = request.split_whitespace().nth(1).unwrap();
                let url = Url::parse(&format!("http://{address}{path}")).unwrap();
                let params = url
                    .query_pairs()
                    .collect::<std::collections::HashMap<_, _>>();
                assert_eq!(url.path(), "/ws/2/recording");
                assert_eq!(params["query"], "recording:\"Fixture Concerto\"");
                assert_eq!(params["limit"], "10");
                assert_eq!(params["offset"], "10");
                assert!(!params.contains_key("inc"));
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let query = "recording:\"Fixture Concerto\"";
        let page = service
            .discovery_recording_search(query, 10, 10)
            .await
            .unwrap();
        assert_eq!(page["recordings"][0]["title"], "Fixture Concerto");
        server.await.unwrap();
        assert_eq!(
            service
                .discovery_recording_search(query, 10, 10)
                .await
                .unwrap(),
            page
        );
    }

    #[tokio::test]
    async fn musicbrainz_artist_search_reuses_cached_portrait_without_extra_fetches() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let body = r#"{"count":1,"artists":[{"id":"00000000-0000-4000-8000-000000000111","name":"Fixture Artist"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("cached-artist-image.sqlite"))
                .unwrap(),
        );
        store
            .set_provider_cache(
                "artists.portrait.artist.v1",
                "00000000-0000-4000-8000-000000000111",
                &json!({"imageUrl":"https://commons.wikimedia.org/fixture.jpg"}),
                3600,
            )
            .unwrap();
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let page = service
            .search_artists_for(
                "musicbrainz",
                "Fixture Artist",
                1,
                25,
                &ArtistCredentials::default(),
            )
            .await
            .unwrap();
        assert_eq!(page.results.len(), 1);
        assert_eq!(
            page.results[0].image_url.as_deref(),
            Some("https://commons.wikimedia.org/fixture.jpg")
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn artist_artwork_chain_falls_back_to_linked_artists_and_caches_both_outcomes() {
        use futures_util::future::BoxFuture;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("artwork-chain.sqlite"))
                .unwrap(),
        );
        let id = "00000000-0000-4000-8000-000000000222";
        let spotify = "4Z8W4fKeB5YxbusRsdQVPb";
        store.set_provider_cache("artists.profile.musicbrainz", id, &json!({"id":id,"relations":[{"type":"free streaming","url":{"resource":format!("https://open.spotify.com/artist/{spotify}")}}]}), 3600).unwrap();
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.endpoints.musicbrainz = "http://127.0.0.1:1/ws/2".into();
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: id.into(),
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        // The own provider answers 503; the linked Spotify artist has the picture.
        let image_for =
            move |target: ArtistRef| -> BoxFuture<'static, Result<Option<String>, String>> {
                counter.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if target.provider == "spotify" {
                        Ok(Some("https://images.test/spotify-artist.jpg".into()))
                    } else {
                        Err("HTTP 503".into())
                    }
                })
            };
        let credentials = ArtistCredentials::default();
        let image = service
            .get_artist_artwork_chained(&artist, None, None, &credentials, &image_for)
            .await
            .unwrap();
        assert_eq!(
            image.as_deref(),
            Some("https://images.test/spotify-artist.jpg")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // Positive results are cached: no further provider calls.
        let again = service
            .get_artist_artwork_chained(&artist, None, None, &credentials, &image_for)
            .await
            .unwrap();
        assert_eq!(again, image);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // A clean miss is cached as a negative, but a miss that skipped a failing step is not.
        let clean = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000333".into(),
        };
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                &clean.id,
                &json!({"id":clean.id,"relations":[]}),
                3600,
            )
            .unwrap();
        let none_calls = Arc::new(AtomicUsize::new(0));
        let none_counter = none_calls.clone();
        let nothing = move |_: ArtistRef| -> BoxFuture<'static, Result<Option<String>, String>> {
            none_counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(None) })
        };
        for _ in 0..2 {
            assert_eq!(
                service
                    .get_artist_artwork_chained(&clean, None, None, &credentials, &nothing)
                    .await
                    .unwrap(),
                None
            );
        }
        assert_eq!(none_calls.load(Ordering::SeqCst), 1);
        let failing = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000444".into(),
        };
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                &failing.id,
                &json!({"id":failing.id,"relations":[]}),
                3600,
            )
            .unwrap();
        let failing_calls = Arc::new(AtomicUsize::new(0));
        let failing_counter = failing_calls.clone();
        let down = move |_: ArtistRef| -> BoxFuture<'static, Result<Option<String>, String>> {
            failing_counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("HTTP 500".into()) })
        };
        for _ in 0..2 {
            assert_eq!(
                service
                    .get_artist_artwork_chained(&failing, None, None, &credentials, &down)
                    .await
                    .unwrap(),
                None
            );
        }
        assert_eq!(failing_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn artist_artwork_only_uses_exact_linked_cached_portrait_without_discography() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("artwork-only.sqlite")).unwrap(),
        );
        let id = "00000000-0000-4000-8000-000000000111";
        store.set_provider_cache("artists.profile.musicbrainz",id,&json!({"id":id,"relations":[{"url":{"resource":"https://www.discogs.com/artist/1234"}}]}),3600).unwrap();
        store
            .set_provider_cache(
                "artists.profile.discogs",
                "1234",
                &json!({"images":[{"uri":"https://images.test/exact-artist.jpg"}]}),
                3600,
            )
            .unwrap();
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.endpoints.musicbrainz = "http://127.0.0.1:1/ws/2".into();
        service.endpoints.discogs = "http://127.0.0.1:1".into();
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: id.into(),
        };
        let image = tokio::time::timeout(
            Duration::from_secs(1),
            service.get_artist_artwork(&artist, &ArtistCredentials::default()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            image.as_deref(),
            Some("https://images.test/exact-artist.jpg")
        );
        assert_eq!(service.cached_musicbrainz_artist_image(id), image);
        assert!(store
            .get_provider_cache("artists.release-groups.musicbrainz", id)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn musicbrainz_album_search_includes_artist_matches() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let request_line = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            let body = r#"{"count":1,"release-groups":[{"id":"00000000-0000-4000-8000-000000000011","title":"good kid, m.A.A.d city","artist-credit":[{"name":"Kendrick Lamar","artist":{"id":"00000000-0000-4000-8000-000000000012","name":"Kendrick Lamar"}}]}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            request_line
        });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("album-artist-search.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let page = service
            .search_albums_for(
                "musicbrainz",
                "Kendrick Lamar good kid",
                1,
                &ArtistCredentials::default(),
            )
            .await
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].title, "good kid, m.A.A.d city");
        assert_eq!(page.items[0].credits[0].name, "Kendrick Lamar");
        let request_line = server.await.unwrap();
        let request_path = request_line.split_whitespace().nth(1).unwrap();
        let request_url = Url::parse(&format!("http://localhost{request_path}")).unwrap();
        let params = request_url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            params.get("query").map(|value| value.as_ref()),
            Some(musicbrainz_release_group_search_query("Kendrick Lamar good kid").as_str())
        );
        assert_eq!(params.get("limit").map(|value| value.as_ref()), Some("25"));
        assert_eq!(params.get("offset").map(|value| value.as_ref()), Some("0"));
    }

    #[tokio::test]
    async fn scoped_discogs_artist_search_only_calls_discogs_and_returns_its_error() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let first = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            let body = r#"{"message":"temporary failure"}"#;
            let response = format!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            first
        });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("scoped-provider.sqlite")).unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.discogs = format!("http://{address}");
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let error = service
            .search_artists_for(
                "discogs",
                "Big Thief",
                1,
                25,
                &ArtistCredentials {
                    discogs_token: Some("test-token".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(error.contains("HTTP 404"));
        let request = server.await.unwrap();
        assert!(
            request.starts_with("GET /database/search?"),
            "unexpected scoped request: {request}"
        );
        assert!(request.contains("type=artist"));
    }

    #[test]
    fn discogs_discography_admits_only_main_artist_releases() {
        let artist = "643508";
        for (title, name, role) in [
            ("Zenetlanos", "Zenet", "Appearance"),
            ("El Siglo Del Loro", "Pala", "TrackAppearance"),
            ("La Paloma De Picasso", "Luis Pastor", "Producer"),
            ("La Sonrisa De Krahe", "Various", "Main"),
            ("Unofficial", "Javier Ruibal", "UnofficialRelease"),
        ] {
            assert!(
                !discogs_main_artist_release(
                    &json!({
                        "title": title, "artist": name, "role": role,
                    }),
                    artist
                ),
                "{title}"
            );
        }
        assert!(discogs_main_artist_release(
            &json!({"artist": "Javier Ruibal", "role": "Main"}),
            artist
        ));
        assert!(discogs_main_artist_release(
            &json!({
                "artist": "Various", "artists": [{"id": 643508, "name": "Javier Ruibal"}],
            }),
            artist
        ));
        assert!(!discogs_main_artist_release(
            &json!({
                "artist": "Various", "artists": [{"id": 643508, "name": "Javier Ruibal", "role": "Producer"}],
            }),
            artist
        ));
    }

    #[test]
    fn discogs_master_and_release_are_distinct_source_entities() {
        let master =
            parse_discogs_release(&json!({"id":123,"type":"master","title":"Pulse"})).unwrap();
        let release =
            parse_discogs_release(&json!({"id":123,"type":"release","title":"Pulse"})).unwrap();
        assert_eq!(master.release.id, release.release.id);
        assert_ne!(master.source_url, release.source_url);
        assert_eq!(master.source_url, "https://www.discogs.com/master/123");
        assert_eq!(release.source_url, "https://www.discogs.com/release/123");
    }

    #[tokio::test]
    async fn discogs_album_search_hit_loads_tracks_without_an_artist_hint() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("discogs-album.sqlite")).unwrap(),
        );
        store
            .set_provider_cache(
                "artists.release-tracks.discogs-release",
                "123",
                &json!({
                    "id": 123, "title": "Abbey Road",
                    "artists": [{"id": 82730, "name": "The Beatles"}],
                    "tracklist": [{"type_": "track", "position": "A1",
                        "title": "Come Together", "duration": "4:20"}]
                }),
                3600,
            )
            .unwrap();
        let service = ArtistService::new(store).unwrap();
        let release = parse_discogs_release(&json!({
            "id": 123, "type": "release", "title": "The Beatles - Abbey Road",
            "year": "1969", "country": "UK", "format": ["Vinyl", "LP", "Album"]
        }))
        .unwrap();
        assert_eq!(release.year, Some(1969));
        assert_eq!(release.country.as_deref(), Some("UK"));
        assert_eq!(release.format.as_deref(), Some("Vinyl, LP, Album"));
        let rows = service
            .get_release_tracks_with_artist_hint(
                &release,
                None,
                &ArtistCredentials {
                    discogs_token: Some("fixture-token".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Come Together");
        assert_eq!(rows[0].artist, "The Beatles");
    }

    #[tokio::test]
    async fn discogs_navigation_checks_full_edition_before_accepting_recording() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("navigation.sqlite")).unwrap(),
        );
        let request = Track {
            title: "La Rumba de Tato".into(),
            artist: "Antoine Tato Garcia".into(),
            album: Some("Rumbason".into()),
            duration_seconds: Some(215.57),
            ..Track::default()
        };
        let credentials = ArtistCredentials {
            discogs_token: Some("fixture-token".into()),
            ..Default::default()
        };
        let service = ArtistService::new(store.clone()).unwrap();
        for (id, duration, matches) in [(29389585, "3:36", true), (25433401, "", false)] {
            store
                .set_provider_cache(
                    "artists.release-tracks.discogs-release",
                    &id.to_string(),
                    &json!({
                        "id": id, "title": "Rumbason",
                        "artists": [{"id": 1312634, "name": "Antoine \"Tato\" Garcia"}],
                        "tracklist": [{"type_": "track", "position": "1",
                            "title": "La Rumba de Tato", "duration": duration}]
                    }),
                    3600,
                )
                .unwrap();
            let hit = parse_discogs_release(&json!({
                "id": id, "type": "release", "title": "Antoine \"Tato\" Garcia - Rumbason"
            }))
            .unwrap();
            assert!(hit.credits[0].artist.is_none());
            let (edition, tracks) = service
                .discogs_navigation_edition(hit, &credentials)
                .await
                .unwrap();
            assert_eq!(edition.title, "Rumbason");
            assert_eq!(edition.credits[0].artist.as_ref().unwrap().id, "1312634");
            assert_eq!(
                tracks[0].provenance["libraryAlbumSnapshot"]["complete"],
                true
            );
            let _ = (&request, matches);
        }
    }

    #[test]
    fn release_cursor_keeps_musicbrainz_offset_and_discogs_page_independent() {
        assert_eq!(parse_release_cursor(None).unwrap(), (Some(0), Some(1)));
        assert_eq!(
            parse_release_cursor(Some("r2:137:4")).unwrap(),
            (Some(137), Some(4))
        );
        assert_eq!(
            parse_release_cursor(Some("r3:137:x")).unwrap(),
            (Some(137), None)
        );
        assert_eq!(
            parse_release_cursor(Some("r3:x:4")).unwrap(),
            (None, Some(4))
        );
        assert_eq!(
            parse_release_cursor(Some("200")).unwrap(),
            (Some(200), Some(3))
        );
    }

    #[tokio::test]
    async fn artist_release_browse_reuses_group_relations_and_preserves_cached_edition_links() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&directory.path().join("group-links.sqlite")).unwrap(),
        );
        let artist = "00000000-0000-4000-8000-000000000111";
        let group = "00000000-0000-4000-8000-000000000112";
        let unlinked = "00000000-0000-4000-8000-000000000113";
        let edition = "00000000-0000-4000-8000-000000000114";
        let master_url = "https://www.discogs.com/master/4293972";
        let edition_url = "https://www.discogs.com/release/412345";
        let namespace = "releases.catalog-identity.musicbrainz.v1";
        store.set_provider_cache("artists.discography.musicbrainz.v2", &format!("{artist}:0"),
            &json!({"release-group-count": 2, "release-groups": [
                {"id": group, "title": "Linked", "relations": [{"url": {"resource": master_url}}]},
                {"id": unlinked, "title": "Unlinked"}
            ]}), PROFILE_TTL).unwrap();
        store.set_provider_cache(namespace, &format!("release-group:{group}"),
            &json!({"releases": [{"id": edition, "relations": [{"url": {"resource": edition_url}}]}]}),
            PROFILE_TTL).unwrap();
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.endpoints.musicbrainz = "http://127.0.0.1:1/ws/2".into();
        let (items, more, _, partial) = service
            .fetch_musicbrainz_album_index(artist, 0)
            .await
            .unwrap();
        assert!(!more && !partial);
        assert_eq!(items[0].identity_links, [master_url]);
        let links = service
            .catalog_release_identity_links(&items[0].release, &items[0].source_url)
            .await
            .unwrap();
        assert_eq!(links, [master_url, edition_url]);
        assert!(
            store
                .get_provider_cache(namespace, &format!("release-group-browse:{unlinked}"))
                .unwrap()
                .is_none(),
            "an empty browse relationship cannot rule out concrete edition links"
        );

        store.set_provider_cache(namespace, &format!("release-group:{unlinked}"),
            &json!({"releases": [{"id": edition, "relations": [{"url": {"resource": edition_url}}]}]}),
            PROFILE_TTL).unwrap();
        let links = service
            .catalog_release_identity_links(&items[1].release, &items[1].source_url)
            .await
            .unwrap();
        assert_eq!(links, [edition_url]);
    }

    #[tokio::test]
    async fn artist_release_browse_retries_without_relationships_when_include_is_rejected() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let group = "00000000-0000-4000-8000-000000000115";
        let server = tokio::spawn(async move {
            for (include, status, body) in [
                (
                    "artist-credits+url-rels",
                    "400 Bad Request",
                    json!({"error": "Unsupported include"}),
                ),
                (
                    "artist-credits",
                    "200 OK",
                    json!({"release-group-count": 1, "release-groups": [
                        {"id": group, "title": "Still available"}
                    ]}),
                ),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                    let len = stream.read(&mut buffer).await.unwrap();
                    assert_ne!(len, 0);
                    bytes.extend_from_slice(&buffer[..len]);
                }
                let request = String::from_utf8(bytes).unwrap();
                let path = request.split_whitespace().nth(1).unwrap();
                let url = Url::parse(&format!("http://{address}{path}")).unwrap();
                assert!(url
                    .query_pairs()
                    .any(|(key, value)| key == "inc" && value == include));
                let body = body.to_string();
                stream.write_all(format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
                ).as_bytes()).await.unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("browse-fallback.sqlite")).unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let artist = "00000000-0000-4000-8000-000000000116";
        let (items, _, _, partial) = service
            .fetch_musicbrainz_album_index(artist, 0)
            .await
            .unwrap();
        server.await.unwrap();
        assert!(!partial);
        assert_eq!(items[0].title, "Still available");
        assert!(items[0].identity_links.is_empty());
        let (cached, _, _, _) = service
            .fetch_musicbrainz_album_index(artist, 0)
            .await
            .unwrap();
        assert_eq!(cached[0].title, "Still available");
    }

    #[test]
    fn album_search_parser_uses_release_group_identity_and_url() {
        let item = parse_musicbrainz_release_group(&json!({
            "id":"00000000-0000-4000-8000-000000000003", "title":"Dragon New Warm Mountain I Believe in You",
            "first-release-date":"2022-02-11", "primary-type":"Album",
            "artist-credit":[{"name":"Big Thief","artist":{"id":"00000000-0000-4000-8000-000000000004","name":"Big Thief"}}]
        })).unwrap();
        assert_eq!(item.primary_type.as_deref(), Some("Album"));
        assert_eq!(
            item.source_url,
            "https://musicbrainz.org/release-group/00000000-0000-4000-8000-000000000003"
        );
        assert_eq!(item.release.provider, "musicbrainz");
    }

    #[test]
    fn explicit_crosslink_parsing_rejects_lookalike_links() {
        assert_eq!(
            discogs_artist_id("https://www.discogs.com/artist/123-Pulse"),
            Some("123".into())
        );
        assert_eq!(
            musicbrainz_artist_id(
                "https://musicbrainz.org/artist/00000000-0000-4000-8000-000000000001"
            ),
            Some("00000000-0000-4000-8000-000000000001".into())
        );
        assert_eq!(
            musicbrainz_artist_id("https://musicbrainz.org/artist/not-an-id"),
            None
        );
        assert_eq!(
            discogs_artist_id("https://discogs.com.evil.test/artist/123"),
            None
        );
    }

    #[test]
    fn recording_tracks_keep_first_release_date_and_unknown_mix_provenance() {
        let track = parse_musicbrainz_recording(&json!({
            "id":"00000000-0000-4000-8000-000000000002", "title":"Night Drive",
            "length":123456.5, "first-release-date":"2004-03-01", "isrcs":["USAAA0400001"],
            "artist-credit":[{"name":"Pulse","joinphrase":"","artist":{"id":"00000000-0000-4000-8000-000000000001","name":"Pulse"}}]
        }), &ArtistRef { provider:"musicbrainz".into(), id:"00000000-0000-4000-8000-000000000001".into() }).unwrap();
        assert_eq!(track.duration_seconds, Some(123.4565));
        assert_eq!(track.release_date.as_deref(), Some("2004-03-01"));
        assert_eq!(track.isrc.as_deref(), Some("USAAA0400001"));
        assert!(track.version.is_none());
        assert_eq!(track.provenance["recordingFirstReleaseDate"], "2004-03-01");
        assert_eq!(
            track.provenance["mixVersion"],
            "unknown; no version inferred from artist or release text"
        );
    }

    #[test]
    fn recording_tracks_keep_missing_or_invalid_musicbrainz_lengths_unknown() {
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000001".into(),
        };
        for (label, length) in [
            ("missing", None),
            ("null", Some(json!(null))),
            ("zero", Some(json!(0))),
            ("negative", Some(json!(-1))),
            ("string", Some(json!("180000"))),
            ("object", Some(json!({"milliseconds":180000}))),
        ] {
            let mut recording = json!({
                "id":"00000000-0000-4000-8000-000000000003",
                "title":"Unknown Length",
                "artist-credit":[{"name":"Pulse","joinphrase":"","artist":{"name":"Pulse"}}]
            });
            if let Some(length) = length {
                recording["length"] = length;
            }
            let parsed = parse_musicbrainz_recording(&recording, &artist)
                .unwrap_or_else(|| panic!("fixture should parse for {label}"));
            assert_eq!(parsed.duration_seconds, None, "{label} length");
        }
    }

    #[test]
    fn recording_duration_refresh_preserves_existing_known_length() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(
            &directory.path().join("artist-recording-duration.sqlite"),
        )
        .unwrap();
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let known = parse_musicbrainz_recording(
            &json!({
                "id":"00000000-0000-4000-8000-000000000004",
                "title":"Cached Duration",
                "length":180000,
                "artist-credit":[{"name":"Pulse","joinphrase":"","artist":{"name":"Pulse"}}]
            }),
            &artist,
        )
        .unwrap();
        store.save_track(&known).unwrap();
        let refreshed_row = parse_musicbrainz_recording(
            &json!({
                "id":"00000000-0000-4000-8000-000000000004",
                "title":"Cached Duration",
                "artist-credit":[{"name":"Pulse","joinphrase":"","artist":{"name":"Pulse"}}]
            }),
            &artist,
        )
        .unwrap();
        let refreshed = store.save_track(&refreshed_row).unwrap();
        assert_eq!(refreshed.duration_seconds, Some(180.0));
    }

    #[test]
    fn chapter_catalog_suggestion_requires_one_exact_match_and_drops_full_recording_isrc() {
        let chapter = Chapter {
            id: "c1".into(),
            title: "Example Artist - Night Drive".into(),
            start_seconds: 0.0,
            end_seconds: 180.0,
            confidence: "source_metadata_unverified".into(),
            suggested_track: None,
            suggestion_confidence: None,
        };
        let recording = json!({
            "id":"00000000-0000-4000-8000-000000000001", "title":"Night Drive", "length":180000,
            "isrcs":["US-ABC-24-00001"],
            "artist-credit":[{"name":"Example Artist","artist":{"id":"00000000-0000-4000-8000-000000000002","name":"Example Artist"}}]
        });
        let (suggested, confidence) =
            chapter_suggestion(&chapter, std::slice::from_ref(&recording));
        assert_eq!(confidence, "exact_unique_catalog_match");
        assert_eq!(suggested.unwrap().isrc, None);
        let (suggested, confidence) = chapter_suggestion(&chapter, &[recording.clone(), recording]);
        assert_eq!(confidence, "ambiguous_catalog_matches");
        assert!(suggested.is_none());
    }

    #[test]
    fn unsafe_links_and_untrusted_refs_are_rejected() {
        assert!(secure_url("javascript:alert(1)").is_none());
        assert!(secure_url("https://user@example.com/artist").is_none());
        assert!(validate_artist_ref(&ArtistRef {
            provider: "musicbrainz".into(),
            id: "bad".into()
        })
        .is_err());
    }

    #[test]
    fn html_markup_is_removed_from_lastfm_bio() {
        assert_eq!(
            strip_html("<p>One &amp; Two</p>\n<b>three</b>"),
            "One & Two\nthree"
        );
        assert_eq!(strip_html("<p>First &amp; more</p><p>Second<br>line<script>unsafe()</script><style>bad</style></p>"), "First & more\n\nSecond\nline");
    }

    #[test]
    fn discogs_member_and_group_relationships_keep_roles_and_provider_ids() {
        let selected = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let items = parse_discogs_artist_relations(
            &json!({
                "name":"Pulse",
                "members":[{"id":12,"name":"Nova","active":true}],
                "groups":[{"id":34,"name":"The Collective","active":false}]
            }),
            &selected,
            "https://www.discogs.com/artist/123",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].credits[1].role, "Member");
        assert_eq!(
            items[0].credits[1].artist.as_ref().unwrap().provider,
            "discogs"
        );
        assert_eq!(items[1].credits[1].role, "Group member of");
        assert_eq!(items[1].description.as_deref(), Some("Former relationship"));
        assert_eq!(items[0].credits[0].artist.as_ref().unwrap(), &selected);
    }

    #[test]
    fn musicbrainz_relations_carry_dates_attributes_and_label_rels() {
        let selected = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let items = parse_musicbrainz_artist_relations(
            &json!({"name":"Pulse","relations":[
                {"type":"member of band","direction":"backward","begin":"1999-03","end":"2004","ended":true,
                 "attributes":["guitar","founder"],"artist":{"id":"a1","name":"Nova"}},
                {"type":"collaboration","begin":"2010","end":null,"ended":false,"attributes":[],
                 "artist":{"id":"a2","name":"Echo"}},
                {"type":"recording contract","begin":"2001","end":null,"ended":true,"attributes":[],
                 "label":{"id":"l1","name":"Deep Records"}},
                {"type":"url","url":{"resource":"https://example.com"}}
            ]}),
            &selected,
            "https://musicbrainz.org/artist/x",
        );
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].date.as_deref(), Some("1999-03 / 2004"));
        assert_eq!(items[0].attributes, vec!["guitar", "founder"]);
        assert_eq!(items[1].date.as_deref(), Some("2010 / "));
        assert_eq!(items[2].date.as_deref(), Some("2001"));
        assert_eq!(items[2].credits[1].role, "label recording contract");
        assert!(items[2].credits[1].artist.is_none());
        assert!(items[2].credits[1].source_url.ends_with("/label/l1"));
    }

    #[test]
    fn discogs_aliases_and_name_variations_become_relationships() {
        let selected = ArtistRef {
            provider: "discogs".into(),
            id: "5".into(),
        };
        let items = parse_discogs_alias_relations(
            &json!({"name":"Pulse","aliases":[{"id":77,"name":"DJ Pulse"}],
                "namevariations":["Pulse (2)","P.U.L.S.E","DJ Pulse","Pulse"]}),
            &selected,
            "https://www.discogs.com/artist/5",
        );
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].credits[1].artist.as_ref().unwrap().id, "77");
        assert_eq!(items[1].credits[1].role, "name variation");
        assert!(items[1].credits[1].artist.is_none());
    }

    #[tokio::test]
    async fn lastfm_catalog_read_reports_pro_without_echoing_the_error_response() {
        let temp = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&temp.path().join("artists.sqlite")).unwrap());
        let service = ArtistService::new(store).unwrap();
        let url = lastfm_read::fixture_url(
            403,
            "application/json",
            r#"{"error":33,"message":"synthetic-fixture-key"}"#,
        )
        .await;
        let error = service
            .get_json("artists.tracks.lastfm", "test", url, 60, None)
            .await
            .unwrap_err();
        assert_eq!(error, lastfm_read::PRO_REQUIRED);
    }

    #[tokio::test]
    async fn provider_cache_avoids_a_second_http_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                observed.fetch_add(1, Ordering::SeqCst);
                let mut request = Vec::new();
                let mut chunk = [0u8; 512];
                loop {
                    let read = stream.read(&mut chunk).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let body = if request.contains("artist.getTopTracks") {
                    r#"{"toptracks":{"track":[{"name":"Signal Bloom","url":"https://www.last.fm/music/Mock/_/Signal+Bloom"}]}}"#
                } else {
                    r#"{"id":"00000000-0000-4000-8000-000000000001","name":"Mock Artist","type":null,"artist-credit":[]}"#
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::test_support::open_store(&temp.path().join("artists.sqlite")).unwrap());
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}");
        let url = Url::parse(&format!("http://{address}/artist?fmt=json")).unwrap();
        let first = service
            .get_json(
                "artists.search.musicbrainz",
                "query-1",
                url.clone(),
                60,
                None,
            )
            .await
            .unwrap();
        let second = service
            .get_json("artists.search.musicbrainz", "query-1", url, 60, None)
            .await
            .unwrap();
        assert_eq!(first, second);
        let parsed_artist = parse_musicbrainz_artist(&first).unwrap();
        assert_eq!(parsed_artist.artist_type, None);
        assert!(parse_musicbrainz_credits(
            &first["artist-credit"],
            "https://musicbrainz.org/artist/mock"
        )
        .is_empty());
        let lastfm_url = Url::parse(&format!(
            "http://{address}/2.0/?method=artist.getTopTracks&api_key=test-secret&format=json"
        ))
        .unwrap();
        let lastfm = service
            .get_json(
                "artists.tracks.lastfm",
                "artist-toptracks",
                lastfm_url,
                60,
                None,
            )
            .await
            .unwrap();
        let parsed_tracks = parse_lastfm_tracks(&lastfm, "Mock Artist", &parsed_artist.artist);
        assert_eq!(parsed_tracks.len(), 1);
        assert_eq!(parsed_tracks[0].title, "Signal Bloom");
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        server.await.unwrap();
    }

    #[test]
    fn lastfm_top_tracks_report_play_counts_when_present() {
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "fixture-artist".into(),
        };
        let recorded = json!({"toptracks": {"track": [
            {"name": "Popular", "playcount": "1234567", "listeners": "800"},
            {"name": "Unreported"},
            {"name": "Garbage", "playcount": "lots"}
        ]}});
        let tracks = parse_lastfm_tracks(&recorded, "Fixture Artist", &artist);
        assert_eq!(tracks[0].provenance["playCount"], 1_234_567);
        assert_eq!(tracks[0].provenance["playCountSource"], "lastfm");
        assert!(tracks[1].provenance.get("playCount").is_none());
        assert!(tracks[2].provenance.get("playCount").is_none());
    }

    #[test]
    fn lastfm_top_track_info_supplies_provider_corrections_for_playback() {
        let artist = ArtistRef {
            provider: "discogs".into(),
            id: "11041".into(),
        };
        let original = "This In Not A Song, It's An Outburst: Or, The Establishment Blues";
        let canonical = "This Is Not a Song, It's an Outburst: Or, the Establishment Blues";
        let top_tracks = json!({"toptracks": {"track": [{"name": original}]}});
        let track = parse_lastfm_tracks(&top_tracks, "Rodriguez", &artist)
            .pop()
            .unwrap();
        let info = json!({
            "name": canonical,
            "artist": {"name": "Rodriguez"},
            "duration": "127000",
            "album": {"title": "Searching for Sugar Man", "image": [
                {"#text": "https://lastfm.freetls.fastly.net/i/u/300x300/fixture-cover.png"},
                {"#text": "https://lastfm.freetls.fastly.net/i/u/300x300/2a96cbd8b46e442fc41c2b86b821562f.png"}
            ]},
        });
        assert!(lastfm_top_track_metadata_available(&track));
        let refreshed = lastfm_top_track_metadata(&track, &info).unwrap();
        assert_eq!(refreshed.id, track.id);
        assert_eq!(refreshed.provider_id, track.provider_id);
        assert_eq!(refreshed.source_url, track.source_url);
        assert_eq!(refreshed.title, canonical);
        assert_eq!(refreshed.duration_seconds, Some(127.0));
        assert_eq!(refreshed.album, track.album);
        assert_eq!(
            refreshed.artwork_url.as_deref(),
            Some("https://lastfm.freetls.fastly.net/i/u/300x300/fixture-cover.png")
        );
        assert_eq!(track.title, original);
        assert_eq!(track.duration_seconds, None);
        assert!(verified_lastfm_track_artwork(&track, &info).is_none());
        let mut exact_artwork = info.clone();
        exact_artwork["name"] = json!(original);
        exact_artwork["duration"] = json!(0);
        assert_eq!(
            verified_lastfm_track_artwork(&track, &exact_artwork),
            refreshed.artwork_url
        );

        let mut exact = info.clone();
        exact["name"] = json!(original);
        exact["mbid"] = json!("01234567-89ab-cdef-0123-456789abcdef");
        let candidate = lastfm_top_track_metadata(&track, &exact).unwrap();
        assert_eq!(
            candidate.provenance["playbackLastfmCandidates"]["album"],
            "Searching for Sugar Man"
        );
        assert_eq!(
            candidate.provenance["playbackLastfmCandidates"]["recordingMbid"],
            "01234567-89ab-cdef-0123-456789abcdef"
        );
        assert_eq!(
            candidate.provenance["playbackLastfmCandidates"]["verified"],
            false
        );
        assert!(refreshed
            .provenance
            .get("playbackLastfmCandidates")
            .is_none());
        exact["mbid"] = json!("not-a-uuid");
        assert!(lastfm_top_track_metadata(&track, &exact)
            .unwrap()
            .provenance["playbackLastfmCandidates"]["recordingMbid"]
            .is_null());
        let mut manual_duration = track.clone();
        manual_duration.duration_seconds = Some(130.0);
        manual_duration.provenance["manualFields"] = json!({"durationSeconds": true});
        assert_eq!(
            lastfm_top_track_metadata(&manual_duration, &info)
                .unwrap()
                .duration_seconds,
            Some(130.0)
        );

        let mut incorrect = info.clone();
        incorrect["artist"]["name"] = json!("Another artist");
        assert!(lastfm_top_track_metadata(&track, &incorrect).is_none());
        incorrect = info;
        incorrect["duration"] = json!("0");
        assert!(lastfm_top_track_metadata(&track, &incorrect)
            .unwrap()
            .duration_seconds
            .is_none());
        let mut manually_edited = track;
        manually_edited.provenance["manualFields"] = json!({"title": true});
        assert!(!lastfm_top_track_metadata_available(&manually_edited));
    }

    #[tokio::test]
    async fn classical_work_composer_requires_work_relationship_and_retains_verified_identity() {
        let work_id = "e9aed5e5-ed35-4244-872e-194862290295";
        let artist_id = "510eaf7a-2c68-4e06-8154-108e88ed0b17";
        let composer = "Johann Sebastian Bach";
        let work_title = "Cello Suite No. 1, BWV 1007";
        let result_title = "Suite for Solo Cello No. 1, BWV 1007";
        let query = format!("work:\"bwv 1007\" AND artist:\"{composer}\"");
        let search_key = format!("{:x}", Sha256::digest(query));
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let service = ArtistService::new(store.clone()).unwrap();
        let mut search = json!({"count":2,"works":[{"id":work_id,"title":result_title}]});
        let mut details = json!({"id":work_id,"title":result_title,"relations":[
            {"target-type":"artist","type":"performer","artist":{"id":artist_id,"name":composer}}
        ]});
        assert!(classical_work_candidates(&search, work_title, Some("bwv 1007")).is_none());
        search["count"] = json!(1);
        assert!(classical_work_candidates(&search, work_title, Some("bwv 100")).is_none());
        store
            .set_provider_cache(
                "artists.classical-work-search.musicbrainz.v1",
                &search_key,
                &search,
                LIST_TTL,
            )
            .unwrap();
        store
            .set_provider_cache(
                "artists.classical-work-details.musicbrainz.v1",
                work_id,
                &details,
                LIST_TTL,
            )
            .unwrap();
        assert!(service
            .resolve_classical_work_composer(composer, work_title, Some("bwv 1007"))
            .await
            .unwrap()
            .is_none());

        details["relations"][0]["type"] = json!("composer");
        store
            .set_provider_cache(
                "artists.classical-work-details.musicbrainz.v1",
                work_id,
                &details,
                LIST_TTL,
            )
            .unwrap();
        assert!(service
            .resolve_classical_work_composer(composer, work_title, Some("bwv 1007"))
            .await
            .unwrap()
            .is_none());
        let subject = json!({"composer":composer,"title":work_title,"catalogue":"bwv 1007"});
        let retry_key = format!("{:x}", Sha256::digest(subject.to_string()));
        store
            .set_provider_cache(
                "artists.classical-work-composer.retry.v1",
                &retry_key,
                &json!(true),
                0,
            )
            .unwrap();
        assert_eq!(
            service
                .resolve_classical_work_composer(composer, work_title, Some("bwv 1007"))
                .await
                .unwrap()
                .as_deref(),
            Some(artist_id)
        );
        store
            .set_provider_cache(
                "artists.classical-work-composer.retry.v1",
                &retry_key,
                &json!(true),
                LIST_TTL,
            )
            .unwrap();
        store
            .set_provider_cache(
                "artists.classical-work-details.musicbrainz.v1",
                work_id,
                &json!({}),
                LIST_TTL,
            )
            .unwrap();
        assert_eq!(
            service
                .resolve_classical_work_composer(composer, work_title, Some("bwv 1007"))
                .await
                .unwrap()
                .as_deref(),
            Some(artist_id)
        );
    }

    #[test]
    fn lastfm_artist_url_requires_a_unique_typed_musicbrainz_relation() {
        let url = "https://open.spotify.com/artist/0123456789012345678901";
        let mbid = "e9aed5e5-ed35-4244-872e-194862290295";
        let artist_relation = json!({"target-type":"artist","artist":{"id":mbid}});
        let mut data = json!({"resource":url,"relations":[artist_relation]});
        let resolved = lastfm_musicbrainz_artist_url_relation(&data, url)
            .unwrap()
            .unwrap();
        assert_eq!(resolved.id, mbid);
        assert!(
            lastfm_musicbrainz_artist_url_relation(&data, "https://example.com/artist/123")
                .is_err()
        );
        data["relations"][0]["target-type"] = json!("release");
        assert!(lastfm_musicbrainz_artist_url_relation(&data, url)
            .unwrap()
            .is_none());
        data["relations"] = json!([artist_relation, {
            "target-type":"artist","artist":{"id":"510eaf7a-2c68-4e06-8154-108e88ed0b17"}
        }]);
        assert!(lastfm_musicbrainz_artist_url_relation(&data, url).is_err());
        data["relations"][1]["artist"]["id"] = json!("invalid");
        assert!(lastfm_musicbrainz_artist_url_relation(&data, url).is_err());
    }

    #[tokio::test]
    async fn lastfm_non_musicbrainz_artist_can_use_cached_exact_relationship_and_recording() {
        let spotify = ArtistRef {
            provider: "spotify".into(),
            id: "0123456789012345678901".into(),
        };
        let url = "https://open.spotify.com/artist/0123456789012345678901";
        let artist_id = "e9aed5e5-ed35-4244-872e-194862290295";
        let recording_id = "510eaf7a-2c68-4e06-8154-108e88ed0b17";
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let service = ArtistService::new(store.clone()).unwrap();
        // Both exact provider responses are already cached. No HTTP is needed.
        store.set_provider_cache("artists.lastfm-artist.musicbrainz-url.v1", url,
            &json!({"resource":url,"relations":[{"target-type":"artist","artist":{"id":artist_id}}]}), LIST_TTL).unwrap();
        store.set_provider_cache("artists.lastfm-recording.musicbrainz.v2", recording_id,
            &json!({"id":recording_id,"title":"Song","length":201000,"isrcs":["US-C4R-22-18190"],
                "artist-credit":[{"name":"Artist","artist":{"id":artist_id}}],"releases":[{"title":"Album"}]}), LIST_TTL).unwrap();
        let lastfm_key = format!("{:x}", Sha256::digest("Artist\0Song"));
        store
            .set_provider_cache(
                "artists.track_info.lastfm",
                &lastfm_key,
                &json!({"track":{"artist":{"name":"Artist"},"name":"Song","mbid":recording_id,
                "duration":"201000","album":{"title":"Album"}}}),
                LIST_TTL,
            )
            .unwrap();
        let track = parse_lastfm_tracks(
            &json!({"toptracks":{"track":[{"name":"Song"}]}}),
            "Artist",
            &spotify,
        )
        .into_iter()
        .next()
        .unwrap();
        let (progress, partial) = tokio::sync::watch::channel(None);
        let refreshed = service
            .refresh_lastfm_top_track(&track, "fixture", Some(&progress))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            partial.borrow().as_ref().unwrap().duration_seconds,
            Some(201.0)
        );
        assert!(
            partial.borrow().as_ref().unwrap().provenance["playbackLastfmMusicBrainzProof"]
                .is_null()
        );
        let proof = &refreshed.provenance["playbackLastfmMusicBrainzProof"];
        assert!(lastfm_artist_proof_matches(&store, &track, proof));
        assert_eq!(proof["isrc"], "USC4R2218190");
        assert_eq!(proof["artistIdentity"]["relationshipUrl"], url);
        assert_eq!(
            catalog_artist_crosswalk::cached_musicbrainz(&store, &spotify)
                .unwrap()
                .id,
            artist_id
        );

        store
            .set_provider_cache(
                "artists.track_info.lastfm",
                &lastfm_key,
                &json!({}),
                LIST_TTL,
            )
            .unwrap();
        let mut carried = track;
        carried.provenance["playbackLastfmMusicBrainzProof"] = proof.clone();
        carried.provenance["playbackLastfmCandidates"] =
            json!({"verified":true,"recordingMbid":recording_id});
        let refreshed = service
            .refresh_lastfm_top_track(&carried, "fixture", None)
            .await
            .unwrap()
            .unwrap();
        assert!(refreshed.provenance["playbackLastfmMusicBrainzProof"].is_null());
        assert!(refreshed.provenance["playbackLastfmCandidates"].is_null());
    }

    #[tokio::test]
    async fn lastfm_youtube_nomination_cannot_authorize_an_unlinked_provider_artist() {
        let spotify = ArtistRef {
            provider: "spotify".into(),
            id: "0123456789012345678901".into(),
        };
        let youtube = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC_x5XG1OV2P6uZZ5FSM9Ttw".into(),
        };
        let youtube_url = youtube_music_catalog::artist_url(&youtube.id);
        let artist_id = "e9aed5e5-ed35-4244-872e-194862290295";
        let spotify_url = lastfm_artist_url(&spotify).unwrap();
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let service = ArtistService::new(store.clone()).unwrap();
        store
            .set_provider_cache(
                "artists.lastfm-artist.musicbrainz-url.v1",
                &spotify_url,
                &json!({"resource":spotify_url,"relations":[]}),
                LIST_TTL,
            )
            .unwrap();
        let youtube_result = json!({"artist":youtube,"name":"Artist","sourceUrl":youtube_url});
        store
            .set_provider_cache(
                "youtube-music.catalog-search.v1",
                "page:1:EgWKAQIgAWoMEA4QChADEAQQCRAF:5:Artist",
                &json!([[youtube_result], false]),
                LIST_TTL,
            )
            .unwrap();
        catalog_artist_crosswalk::cache_verified_musicbrainz(
            &store,
            &youtube,
            artist_id,
            &youtube_url,
        );
        let mut profile = json!({"id":artist_id,"relations":[{"url":{"resource":youtube_url}}]});
        store
            .set_provider_cache("artists.profile.musicbrainz", artist_id, &profile, LIST_TTL)
            .unwrap();
        assert!(service
            .lastfm_artist_identity(&spotify, "Artist")
            .await
            .is_none());
        let retry_key = format!("{}:{}", spotify.provider, spotify.id);
        assert!(store
            .get_provider_cache(LASTFM_ARTIST_RETRY_CACHE, &retry_key)
            .unwrap()
            .is_some());
        store
            .set_provider_cache(LASTFM_ARTIST_RETRY_CACHE, &retry_key, &json!(true), 0)
            .unwrap();
        profile["relations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"url":{"resource":spotify_url}}));
        store
            .set_provider_cache("artists.profile.musicbrainz", artist_id, &profile, LIST_TTL)
            .unwrap();
        assert_eq!(
            service
                .lastfm_artist_identity(&spotify, "Artist")
                .await
                .map(|(artist, url)| (artist.id, url)),
            Some((artist_id.into(), spotify_url)),
        );
    }

    #[tokio::test]
    async fn lastfm_youtube_song_lead_stays_retrieval_only_after_recording_corroboration() {
        let store =
            Arc::new(crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap());
        let service = ArtistService::new(store.clone()).unwrap();
        let artist = ArtistRef {
            provider: "spotify".into(),
            id: "0123456789012345678901".into(),
        };
        let youtube = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC80iwcArxltADbfXSS9oGCQ".into(),
        };
        let track = parse_lastfm_tracks(
            &json!({"toptracks":{"track":[{"name":"Song"}]}}),
            "Artist",
            &artist,
        )
        .into_iter()
        .next()
        .unwrap();
        let artist_mbid = "e9aed5e5-ed35-4244-872e-194862290295";
        let recording_mbid = "510eaf7a-2c68-4e06-8154-108e88ed0b17";
        let candidate = Candidate {
            id: "youtube:6FnbPTaoahM".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=6FnbPTaoahM".into(),
            title: "Song".into(),
            duration_seconds: Some(190.0),
            source_metadata: Some(json!({
                "playbackMusicCatalogCandidate":true,"catalogTitle":"Song","catalogDurationSeconds":190,
                "catalogAlbum":"Studio Album","albumBrowseId":"MPREb_uUS2Kaw1EJ0",
                "catalogArtistCredits":[{"name":"Artist","providerId":youtube.id}]
            })),
            ..Default::default()
        };
        let mut other = candidate.clone();
        other.id = "youtube:2iF9-LAVcjE".into();
        other.url = "https://www.youtube.com/watch?v=2iF9-LAVcjE".into();
        assert!(lastfm_catalog_song_lead(&track, &[candidate.clone(), other]).is_err());
        let mut live = candidate.clone();
        live.source_metadata.as_mut().unwrap()["catalogAlbum"] = json!("Live Album");
        assert!(lastfm_catalog_song_lead(&track, &[live]).is_err());

        catalog_artist_crosswalk::cache_verified_musicbrainz(
            &store,
            &artist,
            artist_mbid,
            &lastfm_artist_url(&artist).unwrap(),
        );
        catalog_artist_crosswalk::cache_verified_musicbrainz(
            &store,
            &youtube,
            artist_mbid,
            &lastfm_artist_url(&youtube).unwrap(),
        );
        let recording = json!({
            "id":recording_mbid,"title":"Song","length":190000,"artist-credit":[{"artist":{"id":artist_mbid}}],
            "releases":[{"title":"Studio Album"}],"isrcs":["US-ABC-12-34567"]
        });
        let query_key = format!("25:0:recording:\"Song\" AND arid:{artist_mbid}");
        store
            .set_provider_cache(
                "discovery.recording-search.musicbrainz",
                &query_key,
                &json!({"count":1,"recordings":[recording]}),
                LIST_TTL,
            )
            .unwrap();
        let mut incompatible = recording.clone();
        incompatible["disambiguation"] = json!("live");
        store
            .set_provider_cache(
                "artists.lastfm-recording.musicbrainz.v2",
                recording_mbid,
                &incompatible,
                LIST_TTL,
            )
            .unwrap();
        assert_eq!(
            service
                .lastfm_catalog_retrieval_query(&track, std::slice::from_ref(&candidate))
                .await,
            Err("unverified")
        );

        store
            .set_provider_cache(
                "artists.lastfm-recording.musicbrainz.v2",
                recording_mbid,
                &recording,
                LIST_TTL,
            )
            .unwrap();
        assert_eq!(
            service
                .lastfm_catalog_retrieval_query(&track, &[candidate])
                .await,
            Ok("Artist Song Studio Album".into()),
        );
        assert!(crate::recording_identity::catalog_lookup_isrc(&track).is_none());
        assert!(track.provenance["recordingId"].is_null());
        assert!(track.album.is_none());
        assert!(store
            .get_provider_cache(
                LASTFM_RECORDING_PROOF_CACHE,
                &lastfm_recording_proof_key(&track, &artist)
            )
            .unwrap()
            .is_none());
    }

    #[test]
    fn lastfm_musicbrainz_corroboration_requires_complete_unique_recording() {
        let artist = "01234567-89ab-cdef-0123-456789abcdef";
        let recording = "11234567-89ab-cdef-0123-456789abcdef";
        let track = Track {
            title: "Tres Hermanos".into(),
            artist: "Hermanos Gutiérrez".into(),
            duration_seconds: Some(201.0),
            provenance: json!({"playbackLastfmCandidates":{"album":"El Bueno Y El Malo","recordingMbid":recording}}),
            ..Track::default()
        };
        let row = json!({"id":recording,"title":"Tres Hermanos","length":201000,
            "artist-credit":[{"name":"Hermanos Gutiérrez","artist":{"id":artist}},{"name":"Dan Auerbach","artist":{"id":"21234567-89ab-cdef-0123-456789abcdef"}}],
            "releases":[{"title":"El Bueno Y El Malo"}]});
        let mut page = json!({"count":1,"recordings":[row.clone()]});
        let proof = corroborate_lastfm_recording(&track, artist, &page).unwrap();
        assert_eq!(proof["recordingMbid"], recording);
        assert_eq!(proof["artistCredit"][1]["name"], "Dan Auerbach");
        let mut details = json!({"id":recording,"title":"Tres Hermanos","length":201000,
            "artist-credit":[{"artist":{"id":artist}}], "isrcs":["US-C4R-22-18190"]});
        assert_eq!(
            lastfm_verified_recording_isrc(&track, &proof, &details).as_deref(),
            Some("USC4R2218190")
        );
        details["isrcs"] = json!(["USC4R2218190", "USABC1234567"]);
        assert!(lastfm_verified_recording_isrc(&track, &proof, &details).is_none());
        details["isrcs"] = json!(["invalid"]);
        assert!(lastfm_verified_recording_isrc(&track, &proof, &details).is_none());
        details["isrcs"] = json!(["USC4R2218190"]);
        details["id"] = json!("different");
        assert!(lastfm_verified_recording_isrc(&track, &proof, &details).is_none());
        page["count"] = json!(2);
        assert!(corroborate_lastfm_recording(&track, artist, &page).is_none());
        page = json!({"count":2,"recordings":[row.clone(),row.clone()]});
        assert!(corroborate_lastfm_recording(&track, artist, &page).is_none());
        page = json!({"count":1,"recordings":[row]});
        page["recordings"][0]["disambiguation"] = json!("live");
        assert!(corroborate_lastfm_recording(&track, artist, &page).is_none());
        page["recordings"][0]["disambiguation"] = json!("");
        page["recordings"][0]["length"] = json!(212000);
        assert!(corroborate_lastfm_recording(&track, artist, &page).is_none());
        page["recordings"][0]["length"] = json!(201000);
        page["recordings"][0]["artist-credit"][0]["artist"]["id"] = json!("different");
        assert!(corroborate_lastfm_recording(&track, artist, &page).is_none());
    }

    #[tokio::test]
    async fn discogs_search_404_keeps_musicbrainz_artist_result_usable() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen_discogs = Arc::new(std::sync::Mutex::new(String::new()));
        let observed_path = seen_discogs.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let read = stream.read(&mut chunk).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let route = request.lines().next().unwrap_or_default().to_owned();
                let (status, body) = if route.starts_with("GET /ws/2/artist?") {
                    (
                        "200 OK",
                        json!({
                            "count":1,
                            "artists":[{"id":"00000000-0000-4000-8000-000000000001","name":"Big Thief","score":"100"}]
                        }),
                    )
                } else {
                    assert!(
                        route.starts_with("GET /database/search?"),
                        "unexpected fixture URL: {route}"
                    );
                    *observed_path.lock().unwrap() = route.clone();
                    ("404 Not Found", json!({"message":"Not Found"}))
                };
                let body = serde_json::to_string(&body).unwrap();
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("artist-search-404.sqlite")).unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        service.endpoints.discogs = format!("http://{address}");
        let page = service
            .search_artists(
                "Big Thief",
                1,
                25,
                &ArtistCredentials {
                    discogs_token: Some("test-token".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(page.results.len(), 1);
        assert_eq!(page.results[0].name, "Big Thief");
        assert_eq!(page.results[0].artist.provider, "musicbrainz");
        assert!(page.warnings.iter().any(|warning| {
            warning.contains("Discogs artist search failed: Provider returned HTTP 404")
        }));
        let route = seen_discogs.lock().unwrap();
        assert!(
            route.starts_with("GET /database/search?"),
            "Discogs API path is wrong: {route}"
        );
        assert!(
            route.contains("type=artist"),
            "Discogs search is not scoped to artists: {route}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn musicbrainz_artist_track_pages_use_recording_count_and_raw_offsets() {
        use axum::{extract::Query, routing::get, Json, Router};
        use std::collections::HashMap;

        let offsets = Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
        let observed = offsets.clone();
        let app = Router::new().route(
            "/ws/2/recording",
            get(move |Query(query): Query<HashMap<String, String>>| {
                let observed = observed.clone();
                async move {
                    let offset = query
                        .get("offset")
                        .and_then(|value| value.parse::<u32>().ok())
                        .unwrap_or(u32::MAX);
                    observed.lock().unwrap().push(offset);
                    let end = if offset == 0 { 100 } else if offset == 100 { 101 } else { offset };
                    let recordings = (offset..end)
                        .map(|index| json!({
                            "id": format!("00000000-0000-4000-8000-{index:012x}"),
                            "title": format!("Recording {index}"),
                            "length": 180000,
                            "artist-credit": [{
                                "name":"Pulse", "joinphrase":"",
                                "artist":{"id":"00000000-0000-4000-8000-000000000001","name":"Pulse"}
                            }]
                        }))
                        .collect::<Vec<_>>();
                    Json(json!({
                        "recording-count":101,
                        "recording-offset":offset,
                        "recordings":recordings
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("artist-track-pagination.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let credentials = ArtistCredentials::default();

        let first = service
            .get_artist_tracks(&artist, None, &credentials)
            .await
            .unwrap();
        assert_eq!(first.items.len(), 100);
        assert_eq!(first.next_cursor.as_deref(), Some("100"));
        let last = service
            .get_artist_tracks(&artist, first.next_cursor.as_deref(), &credentials)
            .await
            .unwrap();
        assert_eq!(last.items.len(), 1);
        assert_eq!(last.next_cursor, None);
        assert_eq!(*offsets.lock().unwrap(), vec![0, 100]);
        server.abort();
    }

    #[tokio::test]
    async fn artist_catalog_title_search_forwards_the_escaped_query_and_filters_other_identities() {
        use axum::{extract::Query, routing::get, Json, Router};
        use std::collections::HashMap;

        const ARTIST: &str = "00000000-0000-4000-8000-000000000001";
        const OTHER_ARTIST: &str = "00000000-0000-4000-8000-000000000002";
        let app = Router::new().route(
            "/ws/2/recording",
            get(|Query(query): Query<HashMap<String, String>>| async move {
                assert_eq!(
                    query["query"],
                    format!(r#"arid:{ARTIST} AND recording:"Song \"Title\"""#)
                );
                assert_eq!(query["offset"], "100");
                let recordings = [ARTIST, OTHER_ARTIST].map(|id| {
                    json!({
                        "id": id,
                        "title": "Song Title",
                        "artist-credit": [{"name":"Same Name", "artist":{"id":id,"name":"Same Name"}}]
                    })
                });
                Json(json!({"count":102,"offset":100,"recordings":recordings}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("artist-catalog-search.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let page = service
            .search_artist_tracks(
                &ArtistRef {
                    provider: "musicbrainz".into(),
                    id: ARTIST.into(),
                },
                Some("100"),
                r#"Song "Title""#,
            )
            .await
            .unwrap();
        assert!(page.catalog_search_available);
        assert_eq!(page.next_cursor, None);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].provider_id, ARTIST);
        server.abort();
    }

    #[tokio::test]
    async fn artist_track_cursor_advances_by_raw_rows_when_a_recording_is_filtered() {
        use axum::{extract::Query, routing::get, Json, Router};
        use std::collections::HashMap;

        let app = Router::new().route(
            "/ws/2/recording",
            get(|Query(_query): Query<HashMap<String, String>>| async move {
                let recordings = (0..100)
                    .map(|index| {
                        if index == 99 {
                            json!({"title":"Malformed row without an ID"})
                        } else {
                            json!({
                                "id": format!("00000000-0000-4000-8000-{index:012x}"),
                                "title": format!("Recording {index}"),
                                "length": 180000,
                                "artist-credit": [{
                                    "name":"Pulse", "joinphrase":"",
                                    "artist":{"id":"00000000-0000-4000-8000-000000000001","name":"Pulse"}
                                }]
                            })
                        }
                    })
                    .collect::<Vec<_>>();
                Json(json!({
                    "recording-count":101,
                    "recording-offset":0,
                    "recordings":recordings
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("artist-track-filtered-page.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let artist = ArtistRef {
            provider: "musicbrainz".into(),
            id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let first = service
            .get_artist_tracks(&artist, None, &ArtistCredentials::default())
            .await
            .unwrap();
        assert_eq!(first.items.len(), 99);
        assert_eq!(first.next_cursor.as_deref(), Some("100"));
        server.abort();
    }

    #[tokio::test]
    async fn musicbrainz_artist_track_pages_reject_invalid_counts_offsets_and_stalls() {
        use axum::{routing::get, Json, Router};
        let pages = [
            json!({"recordings":[]}),
            json!({"recording-count":-1,"recordings":[]}),
            json!({"recording-count":4294967296u64,"recordings":[]}),
            json!({"recording-count":1,"recording-offset":1,"recordings":[]}),
            json!({"recording-count":1,"recording-offset":"bad","recordings":[]}),
            json!({"recording-count":1,"recordings":null}),
            json!({"recording-count":1,"recordings":[]}),
            json!({"recording-count":0,"recordings":[{}]}),
            json!({"recording-count":101,"recordings":vec![json!({});101]}),
        ];
        for page in pages {
            let app = Router::new().route(
                "/ws/2/recording",
                get(move || {
                    let page = page.clone();
                    async move { Json(page) }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let temp = tempfile::tempdir().unwrap();
            let store = Arc::new(
                crate::test_support::open_store(&temp.path().join("invalid-page.sqlite")).unwrap(),
            );
            let mut service = ArtistService::new(store).unwrap();
            service.endpoints.musicbrainz = format!("http://{address}/ws/2");
            let artist = ArtistRef {
                provider: "musicbrainz".into(),
                id: "00000000-0000-4000-8000-000000000001".into(),
            };
            assert!(service
                .get_artist_tracks(&artist, None, &ArtistCredentials::default())
                .await
                .is_err());
            server.abort();
        }
    }

    #[tokio::test]
    async fn release_pages_stop_requesting_each_provider_after_its_last_page() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let read = stream.read(&mut chunk).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let route = request.lines().next().unwrap_or_default();
                let body = if route.starts_with("GET /ws/2/release?") {
                    observed.fetch_add(1, Ordering::SeqCst);
                    let offset_62 = route.contains("offset=62");
                    let start = if offset_62 { 62 } else { 0 };
                    let count = if offset_62 { 23 } else { 62 };
                    json!({
                        "release-count":85,
                        "releases":(start..start + count).map(|index| json!({"id":format!("mb-{index}"),"title":format!("MB {index}")})).collect::<Vec<_>>()
                    })
                } else if route.starts_with("GET /artists/123/releases?") {
                    observed.fetch_add(1, Ordering::SeqCst);
                    json!({
                        "pagination":{"pages":1},
                        "releases":(1..=65).map(|index| json!({"id":index,"type":"release","role":"Main","title":format!("DG {index}")})).collect::<Vec<_>>()
                    })
                } else {
                    panic!("Unexpected provider request: {route}");
                };
                let body = serde_json::to_string(&body).unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("release-pages.sqlite")).unwrap(),
        );
        let mbid = "00000000-0000-4000-8000-000000000001";
        store
            .save_artist_mapping("musicbrainz", mbid, "discogs:123")
            .unwrap();
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        service.endpoints.discogs = format!("http://{address}");
        let selected = ArtistRef {
            provider: "musicbrainz".into(),
            id: mbid.into(),
        };
        let credentials = ArtistCredentials {
            discogs_token: Some("test-token".into()),
            ..Default::default()
        };

        let first = service
            .get_artist_releases(&selected, None, &credentials)
            .await
            .unwrap();
        assert_eq!(first.items.len(), 127);
        assert_eq!(first.next_cursor.as_deref(), Some("r3:62:x"));
        // Force any repeated Discogs page request to reach the fixture server.
        store
            .set_provider_cache(
                "artists.releases.discogs",
                "123:1",
                &json!({"expired":true}),
                0,
            )
            .unwrap();
        let second = service
            .get_artist_releases(&selected, first.next_cursor.as_deref(), &credentials)
            .await
            .unwrap();
        assert_eq!(second.items.len(), 23);
        assert_eq!(second.next_cursor, None);
        assert_eq!(
            requests.load(Ordering::SeqCst),
            3,
            "Discogs is exhausted after its first page and must not be fetched again"
        );
        server.abort();
    }

    #[test]
    fn musicbrainz_track_parser_preserves_compilation_credits_and_occurrences() {
        let edition = "00000000-0000-4000-8000-000000000002";
        let recording = "00000000-0000-4000-8000-000000000003";
        let rows = parse_musicbrainz_release_tracks(
            &json!({
                "title":"Compilation", "artist-credit":[{"name":"Various Artists"}],
                "cover-art-archive":{"front":true},
                "release-group":{"id":"00000000-0000-4000-8000-000000000005"},
                "media":[{"position":1,"tracks":[
                    {"id":"not-a-recording-mbid","number":"1","position":1,"title":"One","recording":{"id":recording,"length":95000}},
                    {"id":"00000000-0000-4000-8000-000000000004","number":"1","position":1,"title":"One (reprise)",
                     "artist-credit":[{"name":"Guest","joinphrase":" feat. "},{"name":"Other Performer"}],
                     "recording":{"length":97000,"artist-credit":[{"name":"Guest"}]}}
                ]}]
            }),
            edition,
            "https://musicbrainz.org/release-group/00000000-0000-4000-8000-000000000005",
            true,
            Some("Selected Artist"),
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].artist, "Various Artists");
        assert_eq!(rows[1].artist, "Guest");
        assert_eq!(
            rows[1].provenance["artistCredits"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            rows[1].provenance["releaseTrackArtistCredits"][0]["joinPhrase"],
            " feat. "
        );
        assert_eq!(
            rows[1].provenance["releaseTrackArtistCredits"][1]["name"],
            "Other Performer"
        );
        assert_ne!(rows[0].id, rows[1].id);
        assert_eq!(rows[0].provenance["recordingId"], recording);
        assert_eq!(rows[0].provenance["artworkAlternates"], json!([
            "https://coverartarchive.org/release/00000000-0000-4000-8000-000000000002/front-250",
            "https://coverartarchive.org/release-group/00000000-0000-4000-8000-000000000005/front-250"
        ]));
        assert_eq!(rows[0].provenance["trackGuid"], "not-a-recording-mbid");
        assert_eq!(rows[0].track_number, Some(1));
        assert_eq!(rows[0].disc_number, Some(1));
        assert!(rows[0].provider_id.contains(recording));
        assert_tracks_round_trip(&rows);
    }

    #[test]
    fn musicbrainz_track_parser_separates_numeric_ordinals_from_printed_numbering() {
        let release_id = "00000000-0000-4000-8000-000000000002";
        let rows = parse_musicbrainz_release_tracks(
            &json!({
                "title":"Album",
                "artist-credit":[{"name":"Artist"}],
                "media":[{"position":2,"tracks":[{
                    "id":"00000000-0000-4000-8000-000000000003",
                    "number":"A1","position":3,"title":"Song",
                    "recording":{"id":"00000000-0000-4000-8000-000000000004","length":120000}
                }]}]
            }),
            release_id,
            &format!("https://musicbrainz.org/release/{release_id}"),
            false,
            None,
        );
        let track = &rows[0];
        assert_eq!(track.track_number, Some(3));
        assert_eq!(track.disc_number, Some(2));
        assert_eq!(track.provenance["trackPosition"], "A1");
        assert_eq!(track.provenance["trackPositionOrdinal"], 3);
        assert_eq!(track.provenance["sourceMediumPosition"], 2);
        assert_eq!(
            crate::recording_identity::trusted_musicbrainz_ordinals(track),
            (Some(3), Some(2))
        );

        let mut cached_legacy = track.clone();
        cached_legacy.track_number = None;
        cached_legacy.disc_number = None;
        cached_legacy
            .provenance
            .as_object_mut()
            .unwrap()
            .remove("trackPositionOrdinal");
        cached_legacy
            .provenance
            .as_object_mut()
            .unwrap()
            .remove("sourceMediumPosition");
        cached_legacy.provenance["trackPosition"] = json!("4");
        cached_legacy.provenance["mediumPosition"] = json!(2);
        assert_eq!(
            crate::recording_identity::trusted_musicbrainz_ordinals(&cached_legacy),
            (Some(4), Some(2))
        );

        cached_legacy.provenance["trackPosition"] = json!("A1");
        assert_eq!(
            crate::recording_identity::trusted_musicbrainz_ordinals(&cached_legacy),
            (None, Some(2)),
            "nonnumeric printed numbers remain provenance, not ordinals"
        );

        cached_legacy.provenance["manualFields"] = json!({"trackNumber":true});
        assert_eq!(
            crate::recording_identity::trusted_musicbrainz_ordinals(&cached_legacy),
            (None, Some(2))
        );
    }

    #[test]
    fn classical_musicbrainz_album_keeps_work_and_uses_recording_performers() {
        let composer =
            json!({"name":"Ludwig van Beethoven", "id":"00000000-0000-4000-8000-000000000001"});
        let orchestra =
            json!({"name":"Vienna Philharmonic", "id":"00000000-0000-4000-8000-000000000002"});
        let conductor =
            json!({"name":"Carlos Kleiber", "id":"00000000-0000-4000-8000-000000000003"});
        let title = "Beethoven: Symphony No. 5, Op. 67: I. Allegro con brio";
        let mut data = json!({"title":"Symphonies Nos. 5 & 7", "media":[{"position":1,"tracks":[{
            "position":1, "number":"1", "title":title, "artist-credit":[{"artist":composer}],
            "recording":{"id":"00000000-0000-4000-8000-000000000004","length":441946,"relations":[
                {"type":"performance","begin":"1974-03-30","end":"1974-03-30","work":{"id":"00000000-0000-4000-8000-000000000005","title":"I. Allegro con brio",
                    "relations":[{"type":"parts","direction":"backward","ordering-key":1,"work":{
                        "id":"00000000-0000-4000-8000-000000000006","title":"Symphony No. 5, Op. 67","type":"Symphony",
                        "relations":[{"type":"composer","artist":composer}]
                    }}]
                }},
                {"type":"performing orchestra","artist":orchestra},
                {"type":"conductor","artist":conductor},
                {"type":"recorded at","target-type":"place","place":{"id":"00000000-0000-4000-8000-000000000008"}}
            ]}
        }]}]});
        let parse = |data: &Value| {
            parse_musicbrainz_release_tracks(
                data,
                "00000000-0000-4000-8000-000000000007",
                "https://musicbrainz.org/release/00000000-0000-4000-8000-000000000007",
                false,
                None,
            )
        };
        let rows = parse(&data);
        assert_eq!(rows[0].title, title);
        assert_eq!(rows[0].artist, "Vienna Philharmonic");
        assert_eq!(
            rows[0].provenance["classicalWork"]["movement"],
            "I. Allegro con brio"
        );
        assert_eq!(
            rows[0].provenance["classicalWork"]["composers"][0]["name"],
            "Ludwig van Beethoven"
        );
        let work = &rows[0].provenance["classicalWork"];
        assert_eq!(work["parentId"], "00000000-0000-4000-8000-000000000006");
        assert_eq!(work["partNumber"], 1);
        assert_eq!(work["performanceDate"], "1974-03-30");
        assert_eq!(
            work["performancePlaceId"],
            "00000000-0000-4000-8000-000000000008"
        );
        assert_eq!(
            rows[0].provenance["recordingRelations"][2]["type"],
            "conductor"
        );
        let identity = crate::recording_identity::RecordingIdentity::from_track(&rows[0]);
        assert_eq!(identity.work_ids, ["00000000-0000-4000-8000-000000000005"]);
        assert!(identity
            .credits
            .iter()
            .all(|credit| credit.name != "Ludwig van Beethoven"));
        data["media"][0]["tracks"][0]["recording"]["relations"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        assert_eq!(parse(&data)[0].artist, "");
    }

    #[test]
    fn musicbrainz_track_parser_uses_track_credit_when_recording_credit_is_empty() {
        let rows = parse_musicbrainz_release_tracks(
            &json!({
                "title":"Compilation",
                "artist-credit":[{"name":"Various Artists"}],
                "media":[{"position":1,"tracks":[{
                    "id":"00000000-0000-4000-8000-000000000008",
                    "number":"1","position":1,"title":"Guest Song",
                    "artist-credit":[{"name":"","artist":{"id":"00000000-0000-4000-8000-000000000009","name":"Guest"}}],
                    "recording":{"id":"00000000-0000-4000-8000-000000000010","length":120000,"artist-credit":[]}
                }]}]
            }),
            "00000000-0000-4000-8000-000000000002",
            "https://musicbrainz.org/release/00000000-0000-4000-8000-000000000002",
            false,
            Some("Selected Artist"),
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].artist, "Guest");
        assert_eq!(rows[0].provenance["artistCredits"][0]["name"], "Guest");
        assert_tracks_round_trip(&rows);
    }

    #[test]
    fn discogs_parser_flattens_subtracks_and_keeps_various_artist_credit() {
        let rows = parse_discogs_release_tracks(
            &json!({
                "title":"Compilation", "artists":[{"id":1,"name":"Various"}],
                "tracklist":[
                    {"type_":"heading","title":"Side A"},
                    {"type_":"index","title":"Suite","position":"A1","sub_tracks":[
                        {"type_":"track","title":"Part I","position":"A1-1","duration":"1:30"},
                        {"type_":"track","title":"Part II","position":"A1-2","duration":"2:00"}
                    ]},
                    {"type_":"track","title":"End","position":"A2","duration":"3:00"}
                ]
            }),
            "123",
            "https://www.discogs.com/master/45",
            true,
            Some("Selected Artist"),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].title, "Part I");
        assert_eq!(rows[0].provenance["parentTitle"], "Suite");
        assert_eq!(rows[0].artist, "Various");
        assert_eq!(rows[0].duration_seconds, Some(90.0));
        assert_eq!(rows[2].title, "End");
        assert_tracks_round_trip(&rows);
    }

    #[test]
    fn discogs_movements_inherit_the_nearest_primary_credit_and_preserve_child_overrides() {
        let release = json!({
            "title":"Collected Works","artists":[{"id":1,"name":"Various"}],
            "tracklist":[
                {"type_":"index","title":"First Suite","artists":[{"id":2,"name":"Quartet A"}],
                    "sub_tracks":[
                        {"title":"Allegro","position":"1"},
                        {"title":"Movements","artists":[{"id":3,"name":"Composer","role":"Composer"}],
                            "sub_tracks":[{"title":"Adagio","position":"2"}]}
                    ]},
                {"type_":"index","title":"Second Suite","artists":[{"id":4,"name":"Quartet B"}],
                    "sub_tracks":[
                        {"title":"Allegro","position":"3"},
                        {"title":"Finale","position":"4","artists":[{"id":5,"name":"Quartet C"}]}
                    ]}
            ]
        });
        let rows = parse_discogs_release_tracks(
            &release,
            "123",
            "https://www.discogs.com/release/123",
            false,
            None,
        );
        assert_eq!(discogs_album_track_count(&release), Some(4));
        assert_eq!(
            rows.iter()
                .map(|row| (row.title.as_str(), row.artist.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Allegro", "Quartet A"),
                ("Adagio", "Quartet A"),
                ("Allegro", "Quartet B"),
                ("Finale", "Quartet C")
            ]
        );
        assert_eq!(rows[0].provenance["parentTitle"], "First Suite");
        assert_eq!(rows[1].provenance["parentTitle"], "Movements");
        assert_eq!(rows[2].provenance["artistCredits"][0]["artist"]["id"], "4");
        assert_tracks_round_trip(&rows);
    }

    #[test]
    fn discogs_parser_uses_main_credits_and_defaults_empty_track_credit_roles() {
        let rows = parse_discogs_release_tracks(
            &json!({
                "title":"Secret Life at the Coliseum",
                "artists":[
                    {"id":8664813,"name":"Fred again..","role":"Main","join":" & "},
                    {"id":634,"name":"Brian Eno","role":"Main"}
                ],
                "tracklist":[
                    {"type_":"track","title":"Enough...","position":"A1","artists":[
                        {"id":8664813,"name":"Fred again..","role":"","join":" & "},
                        {"id":634,"name":"Brian Eno","role":""}
                    ]},
                    {"type_":"track","title":"Secret","position":"A2"}
                ]
            }),
            "36487582",
            "https://www.discogs.com/release/36487582",
            false,
            None,
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Enough...");
        assert_eq!(rows[0].artist, "Fred again.. & Brian Eno");
        assert_eq!(rows[1].artist, "Fred again.. & Brian Eno");
        assert_tracks_round_trip(&rows);
    }

    #[test]
    fn discogs_non_artist_track_credit_does_not_blank_the_release_artist() {
        let rows = parse_discogs_release_tracks(
            &json!({
                "title":"Release",
                "artists":[{"id":8664813,"name":"Fred again..","role":"Main"}],
                "tracklist":[{"type_":"track","title":"Enough...","position":"A1","artists":[
                    {"id":634,"name":"Brian Eno","role":"Remix"}
                ]}]
            }),
            "12345",
            "https://www.discogs.com/release/12345",
            false,
            None,
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].artist, "Fred again..");
        let credits = rows[0].provenance["artistCredits"].as_array().unwrap();
        assert_eq!(credits.len(), 2);
        assert_eq!(credits[0]["role"], "Main");
        assert_eq!(credits[1]["role"], "Remix");
    }
    #[tokio::test]
    async fn spotify_album_crosswalk_fetches_exact_url_and_release_then_returns_occurrence() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let responses = [
                include_str!("../../../src-tauri/fixtures/mb-url-relations.json"),
                include_str!("../../../src-tauri/fixtures/mb-release-public.json"),
            ];
            let mut paths = Vec::new();
            for body in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let read = stream.read(&mut chunk).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request);
                paths.push(request.lines().next().unwrap_or_default().to_owned());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            paths
        });
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("spotify-mb-crosswalk.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = format!("http://{address}/ws/2");
        let album: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/spotify-album.json"
        ))
        .unwrap();
        let mapped = service
            .verify_spotify_album_recording(&album, "0j8ulfrtVtBnyBr6p0CfFu", 1)
            .await
            .unwrap();
        assert_eq!(
            mapped.musicbrainz_release_id,
            "b8254485-3b63-4e55-8776-7bd713fe3dd7"
        );
        assert_eq!(
            mapped.musicbrainz_recording_id,
            "5a1d6c4a-bd16-4d09-87da-6af8d4daf36c"
        );
        assert_eq!(mapped.spotify_position, 1);
        assert_eq!(mapped.musicbrainz_title, "Kaval Sviri (The Flute Plays)");
        assert_eq!(mapped.musicbrainz_duration_ms, Some(131000));
        assert!(!mapped.provider_artist_credit_matches);
        let cached = service
            .get_verified_spotify_recording("6E4eD35ZrPXH2bF6LnPphg", "0j8ulfrtVtBnyBr6p0CfFu", 1)
            .unwrap()
            .unwrap();
        assert_eq!(cached, mapped);
        assert_eq!(
            service
                .get_verified_spotify_recording_by_album_track(
                    "6E4eD35ZrPXH2bF6LnPphg",
                    "0j8ulfrtVtBnyBr6p0CfFu",
                )
                .unwrap()
                .unwrap(),
            mapped,
        );
        write_verified_spotify_recording_sidecar(&service.store, &mapped, 2).unwrap();
        assert!(service
            .get_verified_spotify_recording_by_album_track(
                "6E4eD35ZrPXH2bF6LnPphg",
                "0j8ulfrtVtBnyBr6p0CfFu",
            )
            .unwrap()
            .is_none());
        assert_eq!(
            service
                .get_verified_spotify_recording(
                    "6E4eD35ZrPXH2bF6LnPphg",
                    "0j8ulfrtVtBnyBr6p0CfFu",
                    1,
                )
                .unwrap()
                .unwrap(),
            mapped
        );
        assert!(service
            .get_verified_spotify_recording("6E4eD35ZrPXH2bF6LnPphX", "0j8ulfrtVtBnyBr6p0CfFu", 1,)
            .unwrap()
            .is_none());
        assert!(service
            .get_verified_spotify_recording_by_album_track(
                "6E4eD35ZrPXH2bF6LnPphX",
                "0j8ulfrtVtBnyBr6p0CfFu",
            )
            .unwrap()
            .is_none());
        let paths = server.await.unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths[0].starts_with("GET /ws/2/url?"));
        assert!(paths[0]
            .contains("resource=https%3A%2F%2Fopen.spotify.com%2Falbum%2F6E4eD35ZrPXH2bF6LnPphg"));
        let request_target = paths[0].split_whitespace().nth(1).unwrap();
        let request_url = Url::parse(&format!("http://localhost{request_target}")).unwrap();
        let includes = request_url
            .query_pairs()
            .filter(|(key, _)| key == "inc")
            .map(|(_, value)| value.into_owned())
            .collect::<Vec<_>>();
        assert_eq!(includes, vec!["release-rels"]);
        let release_target = paths[1].split_whitespace().nth(1).unwrap();
        let release_url = Url::parse(&format!("http://localhost{release_target}")).unwrap();
        let release_includes = release_url
            .query_pairs()
            .filter(|(key, _)| key == "inc")
            .map(|(_, value)| value.into_owned())
            .collect::<Vec<_>>();
        assert_eq!(release_includes, vec!["recordings+artist-credits"]);
        assert!(paths[1].starts_with("GET /ws/2/release/b8254485-3b63-4e55-8776-7bd713fe3dd7?"));
    }

    #[test]
    fn verified_spotify_unique_index_is_invalidated_by_duplicate_or_missing_target() {
        let temp = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&temp.path().join("spotify-mb-invalidation.sqlite"))
                .unwrap();
        let album: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/spotify-album.json"
        ))
        .unwrap();
        let relations = normalize_url_relations(
            &serde_json::from_str::<Value>(include_str!(
                "../../../src-tauri/fixtures/mb-url-relations.json"
            ))
            .unwrap(),
        )
        .unwrap();
        let release = normalize_musicbrainz_release(
            &serde_json::from_str::<Value>(include_str!(
                "../../../src-tauri/fixtures/mb-release-public.json"
            ))
            .unwrap(),
        )
        .unwrap();
        let occurrence =
            resolve_occurrence(&album, "0j8ulfrtVtBnyBr6p0CfFu", 1, &relations, &release).unwrap();
        for occurrence_count in [2, 0] {
            write_verified_spotify_recording_sidecar(&store, &occurrence, 1).unwrap();
            assert!(read_verified_spotify_recording_sidecar(
                &store,
                &occurrence.spotify_album_id,
                &occurrence.spotify_track_id
            )
            .unwrap()
            .is_some());
            invalidate_verified_spotify_recording_sidecar(
                &store,
                &occurrence.spotify_album_id,
                &occurrence.spotify_track_id,
                occurrence_count,
            )
            .unwrap();
            assert!(read_verified_spotify_recording_sidecar(
                &store,
                &occurrence.spotify_album_id,
                &occurrence.spotify_track_id
            )
            .unwrap()
            .is_none());
        }
    }

    #[tokio::test]
    async fn spotify_same_title_track_outside_album_is_rejected_before_catalog_http() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::test_support::open_store(&temp.path().join("spotify-mb-negative.sqlite"))
                .unwrap(),
        );
        let mut service = ArtistService::new(store).unwrap();
        service.endpoints.musicbrainz = "http://127.0.0.1:9/ws/2".into();
        let album: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/spotify-album.json"
        ))
        .unwrap();
        let error = service
            .verify_spotify_album_recording(&album, "64rvuYgKLuIHqacdZZiwPr", 1)
            .await
            .unwrap_err();
        assert!(error.contains("Spotify album occurrence"));
    }
}

#[cfg(test)]
#[path = "artists_discography_tests.rs"]
mod discography_tests;
