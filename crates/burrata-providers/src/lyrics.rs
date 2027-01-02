//! On-demand LRCLIB lookup for the current track only.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use url::Url;

const ENDPOINT: &str = "https://lrclib.net/api/get";
const SEARCH_ENDPOINT: &str = "https://lrclib.net/api/search";
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_LYRICS_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 800;
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const LOOKUP_BUDGET: Duration = Duration::from_secs(14);
#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_ENDPOINTS: (Url, Url);
}
#[cfg(feature = "test-support")]
tokio::task_local! {
    /// A single LRCLIB response scoped to an in-process server test.
    pub static TEST_RECORD: (String, ApiRecord);
}
const CACHE_LIMIT: usize = 128;

#[derive(Debug, Clone)]
pub struct LyricsRequest {
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    pub duration_seconds: f64,
}

/// Metadata from the visible player item. WebView playback does not always
/// publish a current item through Rust's native playback snapshot, so the UI
/// supplies its current item when that snapshot is idle. The UI discards late
/// responses when its playback scope changes.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsRequestInput {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub track_id: Option<String>,
    #[serde(default)]
    pub local_path: Option<String>,
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    pub duration_seconds: f64,
    #[serde(default)]
    pub playback_range: Option<Value>,
    #[serde(default)]
    pub radio: bool,
    #[serde(default)]
    pub detection: Option<DetectedLyricsContext>,
    #[serde(skip_deserializing, default)]
    pub detected_track_verified: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedLyricsContext {
    pub track_id: String,
    pub generation: u64,
    pub seek_serial: u64,
    pub resource_key: String,
    pub detected_at_seconds: f64,
}

pub fn detected_request(input: Option<&LyricsRequestInput>) -> Option<LyricsRequest> {
    let input = input.filter(|input| input.detected_track_verified)?;
    Some(LyricsRequest {
        track_name: input.track_name.clone(),
        artist_name: input.artist_name.clone(),
        album_name: input.album_name.clone(),
        // A detection point is an identity hint, not an exact song boundary.
        duration_seconds: 0.,
    })
}

/// Detection observations use source-absolute time. Native explicit-range
/// snapshots expose a range-relative position; WebView publishes the source
/// position separately from its ordinary relative player position.
pub fn detection_playback_position(snapshot: &Value) -> Option<f64> {
    if snapshot["engine"].as_str() == Some("native") {
        let position = snapshot["position"].as_f64()?;
        let range_start = snapshot["track"]["playbackRange"]["startTime"]
            .as_f64()
            .unwrap_or(0.0);
        let absolute = position + range_start;
        absolute.is_finite().then_some(absolute)
    } else {
        snapshot["absolutePosition"]
            .as_f64()
            .or_else(|| snapshot["position"].as_f64())
    }
}

impl From<LyricsRequestInput> for LyricsRequest {
    fn from(input: LyricsRequestInput) -> Self {
        Self {
            track_name: input.track_name,
            artist_name: input.artist_name,
            album_name: input.album_name,
            duration_seconds: input.duration_seconds,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LyricsLine {
    pub id: String,
    /// Absolute source timestamp, or `None` for an unsynchronized paragraph.
    pub time_seconds: Option<f64>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LyricsMatch {
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    pub duration_seconds: f64,
    pub duration_delta_seconds: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LyricsResponse {
    pub status: String,
    pub provider: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<String>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub matched: Option<LyricsMatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<LyricsLine>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plain_lyrics: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_offset_seconds: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiRecord {
    // LRCLIB sends both `name` and `trackName`. `name` must remain an
    // ignored extra field, not an alias that makes serde reject duplicates.
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    pub duration: f64,
    pub instrumental: bool,
    pub synced_lyrics: Option<String>,
    pub plain_lyrics: Option<String>,
}

#[derive(Clone)]
struct Cached {
    inserted: Instant,
    value: LyricsResponse,
}

fn cache() -> &'static Mutex<HashMap<String, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalized(value: &str) -> String {
    crate::matching::normalize(value)
}

fn valid_text(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub fn request_key(request: &LyricsRequest) -> String {
    format!(
        "{}\0{}\0{}\0{:.3}",
        normalized(&request.track_name),
        normalized(&request.artist_name),
        request
            .album_name
            .as_deref()
            .map(normalized)
            .unwrap_or_default(),
        request.duration_seconds
    )
}

pub fn response(status: &str) -> LyricsResponse {
    LyricsResponse {
        status: status.into(),
        provider: "lrclib",
        source_hash: None,
        matched: None,
        lines: None,
        plain_lyrics: None,
        source_offset_seconds: None,
    }
}

/// Encode source lyrics as UTF-8 text in the format-native lyrics tag. Timed
/// sources retain LRC timestamps and offset; related choices remain plain text.
pub fn embedding_text(document: &LyricsResponse) -> Option<String> {
    if !matches!(document.status.as_str(), "synced" | "unsynced") {
        return None;
    }
    let lines = document.lines.as_ref()?;
    let mut text = if document.status == "synced" {
        lines
            .iter()
            .map(|line| {
                let centis = (line.time_seconds.unwrap_or(0.0) * 100.0).round() as u64;
                format!(
                    "[{:02}:{:02}.{:02}]{}",
                    centis / 6000,
                    (centis / 100) % 60,
                    centis % 100,
                    line.text
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        document.plain_lyrics.clone().unwrap_or_else(|| {
            lines
                .iter()
                .map(|l| l.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        })
    };
    if document.status == "synced" {
        if let Some(offset) = document.source_offset_seconds {
            if offset.is_finite() && offset.abs() <= 300.0 && offset != 0.0 {
                text = format!("[offset:{:+}]\n{text}", (offset * 1000.0).round() as i64);
            }
        }
    }
    (!text.trim().is_empty() && text.len() <= 65536 && !text.contains('\0')).then_some(text)
}

/// Reuse lyrics already returned by an explicit SongRec identification. This
/// never starts recognition or fetches an unrelated public-page lyric block.
static SHAZAM_LYRICS: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();
fn shazam_cache() -> &'static Mutex<HashMap<String, Cached>> {
    SHAZAM_LYRICS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn shazam_pair(title: &str, artist: &str) -> String {
    format!(
        "{}\0{}",
        crate::matching::normalize(title),
        crate::matching::normalize(artist)
    )
}
pub fn retain_shazam_lyrics(track: &Value) {
    let Some(title) = track["title"].as_str().filter(|text| valid_text(text)) else {
        return;
    };
    let Some(artist) = track["subtitle"].as_str().filter(|text| valid_text(text)) else {
        return;
    };
    let Some(id) = track["key"].as_str() else {
        return;
    };
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|c| c.is_ascii_digit()) {
        return;
    }
    let Some(sections) = track["sections"].as_array().filter(|s| s.len() <= 32) else {
        return;
    };
    let Some(section) = sections
        .iter()
        .find(|s| s["type"].as_str() == Some("LYRICS"))
    else {
        return;
    };
    let Some(text) = section["text"]
        .as_array()
        .filter(|lines| !lines.is_empty() && lines.len() <= MAX_LINES)
    else {
        return;
    };
    let mut paragraphs = Vec::new();
    let mut bytes = 0usize;
    for value in text {
        let Some(line) = value.as_str() else {
            return;
        };
        bytes = bytes.saturating_add(line.len()).saturating_add(1);
        if bytes > MAX_LYRICS_BYTES || line.chars().any(|c| c.is_control()) {
            return;
        }
        paragraphs.push(line);
    }
    let plain = paragraphs.join("\n");
    if plain.trim().is_empty() {
        return;
    }
    let lines = parse_plain_lines(&plain);
    let value = LyricsResponse {
        status: "unsynced".into(),
        provider: "shazam",
        source_hash: Some(source_hash_for_lines(&lines)),
        matched: None,
        lines: Some(lines),
        plain_lyrics: Some(plain),
        source_offset_seconds: None,
    };
    if let Ok(mut cache) = shazam_cache().lock() {
        cache.retain(|_, value| value.inserted.elapsed() < CACHE_TTL);
        if cache.len() >= 64 {
            if let Some(key) = cache.keys().next().cloned() {
                cache.remove(&key);
            }
        }
        cache.insert(
            shazam_pair(title, artist),
            Cached {
                inserted: Instant::now(),
                value,
            },
        );
    }
}
fn shazam_fallback(request: &LyricsRequest, primary: LyricsResponse) -> LyricsResponse {
    if !matches!(
        primary.status.as_str(),
        "notFound" | "unmatched" | "unavailable" | "providerUnavailable"
    ) {
        return primary;
    }
    shazam_cache()
        .lock()
        .ok()
        .and_then(|cache| {
            cache
                .get(&shazam_pair(&request.track_name, &request.artist_name))
                .filter(|cached| cached.inserted.elapsed() < CACHE_TTL)
                .map(|cached| cached.value.clone())
        })
        .unwrap_or(primary)
}

pub fn valid_request(request: &LyricsRequest) -> bool {
    valid_request_names(request) && (1.0..=3600.0).contains(&request.duration_seconds)
}

fn valid_request_names(request: &LyricsRequest) -> bool {
    valid_text(&request.track_name)
        && valid_text(&request.artist_name)
        && request.album_name.as_deref().is_none_or(valid_text)
}

pub(crate) fn public_radio_request(input: &LyricsRequestInput) -> Option<LyricsRequest> {
    if !(0.0..=3600.0).contains(&input.duration_seconds) {
        return None;
    }
    radio_request(&Value::Null, Some(input))
}

/// A guest names a song directly. Radio lyrics use public search and the
/// returned lyrics are plain text even when the song has a known duration.
pub async fn public_visible_lyrics(input: LyricsRequestInput) -> LyricsResponse {
    if input.playback_range.is_some() {
        return response("invalidRequest");
    }
    if !input.radio {
        return public_lyrics(&input.into()).await;
    }
    let Some(request) = public_radio_request(&input) else {
        return response("invalidRequest");
    };
    #[cfg(feature = "test-support")]
    if let Ok((_, record)) = TEST_RECORD.try_with(Clone::clone) {
        return if radio_record_matches(&request, &record) {
            untimed_record(&request, record)
        } else {
            response("unmatched")
        };
    }
    #[cfg(test)]
    let endpoint = TEST_ENDPOINTS
        .try_with(|(_, search)| search.clone())
        .unwrap_or_else(|_| Url::parse(SEARCH_ENDPOINT).unwrap());
    #[cfg(not(test))]
    let endpoint = Url::parse(SEARCH_ENDPOINT).unwrap();
    tokio::time::timeout(LOOKUP_BUDGET, radio_search(&request, &endpoint))
        .await
        .unwrap_or_else(|_| response("providerUnavailable"))
}

/// The public sources alone, without the host's remembered choices, files or recognition cache:
/// LRCLIB, and YouTube Music for a song LRCLIB does not have.
pub async fn public_lyrics(request: &LyricsRequest) -> LyricsResponse {
    if !valid_request(request) {
        return response("invalidRequest");
    }
    #[cfg(feature = "test-support")]
    if let Ok((_, record)) = TEST_RECORD.try_with(Clone::clone) {
        return classify_record(request, record);
    }
    let primary = lrclib_lyrics(request, LOOKUP_BUDGET).await;
    if !missing(&primary) {
        return primary;
    }
    crate::lyrics_youtube::find(request)
        .await
        .unwrap_or(primary)
}

/// No source asked so far had lyrics for the song.
pub fn missing(found: &LyricsResponse) -> bool {
    matches!(
        found.status.as_str(),
        "notFound" | "unmatched" | "unavailable" | "providerUnavailable"
    )
}

async fn lrclib_lyrics(request: &LyricsRequest, budget: Duration) -> LyricsResponse {
    #[cfg(test)]
    if let Ok((get, search)) = TEST_ENDPOINTS.try_with(Clone::clone) {
        return public_lyrics_at(request, get, &search, budget).await;
    }
    public_lyrics_at(
        request,
        Url::parse(ENDPOINT).expect("static LRCLIB endpoint"),
        &Url::parse(SEARCH_ENDPOINT).expect("static LRCLIB search endpoint"),
        budget,
    )
    .await
}

async fn public_lyrics_at(
    request: &LyricsRequest,
    mut url: Url,
    search: &Url,
    budget: Duration,
) -> LyricsResponse {
    if !valid_request(request) {
        return response("invalidRequest");
    }
    url.query_pairs_mut()
        .append_pair("track_name", request.track_name.trim())
        .append_pair("artist_name", request.artist_name.trim());
    if let Some(album) = request.album_name.as_deref() {
        url.query_pairs_mut()
            .append_pair("album_name", album.trim());
    }
    url.query_pairs_mut()
        .append_pair("duration", &format!("{:.0}", request.duration_seconds));

    let deadline = tokio::time::Instant::now() + budget;
    tokio::time::timeout_at(
        deadline,
        lookup_with_search(&url, search, request, deadline),
    )
    .await
    .unwrap_or_else(|_| response("providerUnavailable"))
}

/// The LRCLIB search address, replaced by a local one in tests.
pub(crate) fn search_endpoint() -> Url {
    #[cfg(test)]
    if let Ok((_, search)) = TEST_ENDPOINTS.try_with(Clone::clone) {
        return search;
    }
    Url::parse(SEARCH_ENDPOINT).expect("static LRCLIB search endpoint")
}

pub async fn get_current_track_lyrics(request: LyricsRequest) -> LyricsResponse {
    cached_track_lyrics(request, None, LOOKUP_BUDGET).await
}

fn track_cache_key(request: &LyricsRequest, radio: Option<&Value>) -> String {
    let key = request_key(request);
    match radio {
        Some(ids) => format!("radio-timed\0{}\0{}\0{key}", ids["shazamId"], ids["isrc"]),
        None => key,
    }
}

pub(crate) async fn cached_track_lyrics(
    request: LyricsRequest,
    radio: Option<&Value>,
    budget: Duration,
) -> LyricsResponse {
    if !valid_request(&request) {
        return response("invalidRequest");
    }
    let key = track_cache_key(&request, radio);
    if let Ok(mut cache) = cache().lock() {
        cache.retain(|_, value| value.inserted.elapsed() < CACHE_TTL);
        if let Some(value) = cache.get(&key) {
            return shazam_fallback(&request, value.value.clone());
        }
    }

    let primary = lrclib_lyrics(&request, budget).await;
    let result = shazam_fallback(&request, primary);
    if !matches!(
        result.status.as_str(),
        "providerUnavailable" | "invalidRequest" | "noCurrentTrack"
    ) {
        if let Ok(mut cache) = cache().lock() {
            if cache.len() >= CACHE_LIMIT {
                if let Some(key) = cache.keys().next().cloned() {
                    cache.remove(&key);
                }
            }
            cache.insert(
                key,
                Cached {
                    inserted: Instant::now(),
                    value: result.clone(),
                },
            );
        }
    }
    result
}

/// Radio identity is the identified song, never the station name or elapsed
/// stream position. Zero runtime is deliberately confined to this plain-text path.
pub fn radio_request(
    snapshot: &Value,
    visible: Option<&LyricsRequestInput>,
) -> Option<LyricsRequest> {
    let native = snapshot["engine"] == "native"
        && matches!(
            snapshot["status"].as_str(),
            Some("playing" | "paused" | "buffering" | "ended")
        );
    let request = if native {
        if !matches!(
            snapshot["track"]["provider"].as_str(),
            Some("radio" | "radioparadise" | "internet-radio")
        ) {
            return None;
        }
        let identified = &snapshot["radioNowPlaying"];
        LyricsRequest {
            track_name: identified["title"].as_str()?.to_owned(),
            artist_name: identified["artist"].as_str()?.to_owned(),
            album_name: identified["metadata"]["album"]
                .as_str()
                .filter(|v| !v.trim().is_empty())
                .map(str::to_owned),
            duration_seconds: 0.,
        }
    } else {
        let input = visible.filter(|input| input.radio && input.playback_range.is_none())?;
        LyricsRequest {
            track_name: input.track_name.clone(),
            artist_name: input.artist_name.clone(),
            album_name: input.album_name.clone(),
            duration_seconds: 0.,
        }
    };
    valid_request_names(&request).then_some(request)
}

/// The recording the radio song was recognized as, with its catalog length. Its synced lyrics must
/// fit that length by the rule of every other song; the engine then knows the position in it.
fn radio_recording_request(snapshot: &Value) -> Option<LyricsRequest> {
    let recording = &snapshot["radioLyrics"];
    let request = LyricsRequest {
        track_name: recording["title"].as_str()?.to_owned(),
        artist_name: recording["artist"].as_str()?.to_owned(),
        album_name: None,
        duration_seconds: recording["durationSeconds"].as_f64()?,
    };
    valid_request(&request).then_some(request)
}

async fn get_radio_track_lyrics(request: LyricsRequest) -> LyricsResponse {
    let key = format!("radio\0{}", request_key(&request));
    if let Some(value) = cache().lock().ok().and_then(|entries| {
        entries
            .get(&key)
            .filter(|entry| entry.inserted.elapsed() < CACHE_TTL)
            .map(|entry| entry.value.clone())
    }) {
        return value;
    }
    let result = shazam_fallback(
        &request,
        radio_search(&request, &Url::parse(SEARCH_ENDPOINT).unwrap()).await,
    );
    if matches!(result.status.as_str(), "unsynced") {
        if let Ok(mut entries) = cache().lock() {
            if entries.len() >= CACHE_LIMIT {
                if let Some(old) = entries.keys().next().cloned() {
                    entries.remove(&old);
                }
            }
            entries.insert(
                key,
                Cached {
                    inserted: Instant::now(),
                    value: result.clone(),
                },
            );
        }
    }
    result
}

async fn radio_search(request: &LyricsRequest, endpoint: &Url) -> LyricsResponse {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("Burrata/{}", crate::tools::app_version()))
        .build()
    else {
        return response("providerUnavailable");
    };
    search_fallback(&client, endpoint, request).await
}

fn radio_text_matches(request: &LyricsRequest, title: &str, artist: &str, duration: f64) -> bool {
    duration.is_finite()
        && duration > 0.
        && duration <= 3600.
        && title_matches(request, title)
        && any_spelling(&request.artist_name, artist, complete_artist_credit_matches)
}

pub(crate) fn radio_record_matches(request: &LyricsRequest, record: &ApiRecord) -> bool {
    !record.instrumental
        && radio_text_matches(
            request,
            &record.track_name,
            &record.artist_name,
            record.duration,
        )
        && (record
            .plain_lyrics
            .as_ref()
            .is_some_and(|text| !text.trim().is_empty())
            || record
                .synced_lyrics
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty()))
}

/// Build a request only from the authoritative currently loaded playback item.
/// Chapter playback is skipped because its local time axis may be an excerpt.
pub fn request_from_snapshot(snapshot: &Value) -> Option<LyricsRequest> {
    if !matches!(
        snapshot.get("status")?.as_str()?,
        "playing" | "paused" | "buffering" | "ended"
    ) {
        return None;
    }
    let track = snapshot.get("track")?.as_object()?;
    if matches!(
        track.get("provider").and_then(Value::as_str),
        Some("radio" | "radioparadise" | "internet-radio")
    ) {
        return None;
    }
    if track
        .get("playbackRange")
        .is_some_and(|range| !range.is_null())
        || track
            .get("provenance")
            .and_then(|p| p.get("approximateExcerpt"))
            .is_some_and(|v| !v.is_null())
    {
        return None;
    }
    let valid_duration = |duration: f64| duration.is_finite() && (1.0..=3600.0).contains(&duration);
    // Imported rows can lack runtime even after the decoder has established it.
    // Use only the authoritative current item's duration, never another visible
    // track, and never persist this playback observation as catalog metadata.
    let duration = track
        .get("durationSeconds")
        .and_then(Value::as_f64)
        .filter(|d| valid_duration(*d))
        .or_else(|| {
            let id = track.get("id")?.as_str()?;
            if snapshot.get("trackId")?.as_str()? != id {
                return None;
            }
            snapshot
                .get("duration")?
                .as_f64()
                .filter(|d| valid_duration(*d))
        })?;
    let title = track.get("title")?.as_str()?;
    let artist = track.get("artist")?.as_str()?;
    let identity = inferred_youtube_upload_identity(
        track.get("provider").and_then(Value::as_str),
        title,
        artist,
    );
    Some(LyricsRequest {
        track_name: identity
            .as_ref()
            .map_or_else(|| title.to_owned(), |(title, _)| title.clone()),
        artist_name: identity
            .as_ref()
            .map_or_else(|| artist.to_owned(), |(_, artist)| artist.clone()),
        album_name: track
            .get("album")
            .and_then(Value::as_str)
            .map(str::to_owned),
        duration_seconds: duration,
    })
}

/// Recover exact title credits only from YouTube's explicit official-upload
/// presentation form when the source has no usable byline. Ordinary hyphenated
/// titles and non-YouTube metadata remain unchanged.
fn inferred_youtube_upload_identity(
    provider: Option<&str>,
    title: &str,
    artist: &str,
) -> Option<(String, String)> {
    if provider != Some("youtube") {
        return None;
    }
    let artist_key = crate::matching::normalize(artist);
    if !artist_key.is_empty()
        && !matches!(
            artist_key.as_str(),
            "unknown" | "unknown artist" | "artist unknown" | "not available" | "n a" | "na"
        )
    {
        return None;
    }
    let source_title = title.trim();
    if let Some(live) =
        crate::metadata_normalization::infer_live_performance(source_title, None, None)
    {
        return Some((live.title, live.artist));
    }
    let (base, presentation) = crate::matching::split_balanced_trailing_parenthetical(source_title)
        .or_else(|| {
            source_title
                .strip_suffix(']')
                .and_then(|value| value.rsplit_once('['))
        })?;
    if !matches!(
        crate::matching::normalize(presentation).as_str(),
        "official audio"
            | "audio oficial"
            | "official video"
            | "official music video"
            | "official lyric video"
            | "lyric video"
            | "lyrics"
            | "visualizer"
    ) {
        return None;
    }
    let (artist, song) = base.split_once(" - ")?;
    let artist = artist.trim();
    let song = song.trim();
    if artist.is_empty()
        || song.is_empty()
        || artist.len() > 200
        || song.len() > 512
        || artist.chars().any(char::is_control)
        || song.chars().any(char::is_control)
    {
        return None;
    }
    Some((song.to_owned(), artist.to_owned()))
}

pub async fn get_current_track_lyrics_from_snapshot(
    snapshot: &Value,
    visible_track: Option<LyricsRequestInput>,
) -> LyricsResponse {
    if let Some(request) = radio_request(snapshot, visible_track.as_ref()) {
        return get_radio_track_lyrics(request).await;
    }
    match request_for_current_track(snapshot, visible_track) {
        Some(request) => get_current_track_lyrics(request).await,
        None => response("noCurrentTrack"),
    }
}

/// Only saved, metadata-consistent player identity can supply catalog aliases.
pub async fn get_current_track_lyrics_with_catalog(
    snapshot: &Value,
    visible: Option<LyricsRequestInput>,
    store: &crate::Store,
    artists: &crate::artists::ArtistService,
) -> LyricsResponse {
    if let Some(request) = detected_request(visible.as_ref()) {
        return get_radio_track_lyrics(request).await;
    }
    if let Some(request) = radio_request(snapshot, visible.as_ref()) {
        if let Some(recording) = radio_recording_request(snapshot) {
            let timed =
                cached_track_lyrics(recording, Some(&snapshot["radioLyrics"]), LOOKUP_BUDGET).await;
            // Reuse plain LRCLIB text only if it also satisfies the station's
            // full-credit rule. Avoid repeating the same search after a plain hit.
            if timed.status == "synced"
                || (timed.status == "unsynced"
                    && timed.provider == "lrclib"
                    && timed.matched.as_ref().is_some_and(|m| {
                        radio_text_matches(
                            &request,
                            &m.track_name,
                            &m.artist_name,
                            m.duration_seconds,
                        )
                    }))
            {
                return timed;
            }
        }
        return get_radio_track_lyrics(request).await;
    }
    let native = snapshot["engine"] == "native"
        && matches!(
            snapshot["status"].as_str(),
            Some("playing" | "paused" | "buffering" | "ended")
        );
    let track_id = if native {
        snapshot["track"]["id"].as_str().map(str::to_owned)
    } else {
        visible.as_ref().and_then(|input| input.track_id.clone())
    };
    let selected_path = if native {
        snapshot["track"]["localPath"].as_str().map(str::to_owned)
    } else {
        visible.as_ref().and_then(|input| input.local_path.clone())
    };
    let Some(request) = request_for_current_track(snapshot, visible) else {
        return response("noCurrentTrack");
    };
    if !valid_request(&request) {
        return response("invalidRequest");
    }
    if let (Some(id), Some(path)) = (track_id.as_deref(), selected_path.as_deref()) {
        if let Some(result) = local_lyrics(store, id, path, &request).await {
            return result;
        }
    }
    let primary = get_current_track_lyrics(request.clone()).await;
    if !matches!(
        primary.status.as_str(),
        "notFound" | "unmatched" | "providerUnavailable" | "unavailable"
    ) {
        return primary;
    }
    let Some(track) = track_id
        .filter(|id| id.len() <= 300)
        .and_then(|id| store.get_track(&id).ok().flatten())
    else {
        return primary;
    };
    if normalized(&track.title) != normalized(&request.track_name)
        || normalized(&track.artist) != normalized(&request.artist_name)
        || track.playback_range.is_some()
        || track
            .duration_seconds
            .is_none_or(|duration| (duration - request.duration_seconds).abs() > 2.0)
    {
        return primary;
    }
    let lookup = async {
        let variants = crate::lyrics_aliases::variants(store, artists, &track, &request).await;
        let native_artists = variants.artists.clone();
        let requests = crate::lyrics_aliases::combine(&request, variants);
        if requests.len() > 1 {
            if let Some(result) = verified_variant_shazam_lyrics(&requests) {
                return Some(result);
            }
            let result = search_verified_variants(&requests).await;
            if matches!(
                result.status.as_str(),
                "synced" | "unsynced" | "instrumental"
            ) {
                return Some(result);
            }
        }
        discover_native_title(&request, &native_artists).await
    };
    match tokio::time::timeout(Duration::from_secs(10), lookup).await {
        Ok(Some(result)) => result,
        _ => primary,
    }
}

use crate::search_names::{has_native_script, spellings};

/// A record whose title differs from the request's, from a verified native-script artist name:
/// the artist is exactly one of `native_artists`, the runtime is within 2 s and every such
/// record in the search results carries the same title. Two different songs within the window
/// make the answer ambiguous and nothing is returned. Only a native-script title can stand for
/// a Latin one; a record with another title in the request's own script is another song.
pub fn native_title_match(
    request: &LyricsRequest,
    native_artists: &[String],
    records: &[ApiRecord],
) -> Option<(LyricsRequest, ApiRecord)> {
    let mut found: Option<(String, &ApiRecord)> = None;
    let mut found_other = false;
    for record in records.iter().take(100) {
        if record.instrumental
            || !record.duration.is_finite()
            || (record.duration - request.duration_seconds).abs() > 2.0
            || !native_artists
                .iter()
                .any(|name| normalized(name) == normalized(&record.artist_name))
            || (record
                .synced_lyrics
                .as_deref()
                .is_none_or(|t| t.trim().is_empty())
                && record
                    .plain_lyrics
                    .as_deref()
                    .is_none_or(|t| t.trim().is_empty()))
        {
            continue;
        }
        let key = normalized(&record.track_name);
        if !title_matches(request, &record.track_name)
            && (has_native_script(&request.track_name) || !has_native_script(&record.track_name))
        {
            // Still counted below: it makes a native title at this runtime ambiguous.
            found_other = true;
            continue;
        }
        match &found {
            Some((existing, _)) if *existing != key => return None,
            Some(_) => {}
            None => found = Some((key, record)),
        }
    }
    let (_, best) = found.filter(|_| !found_other)?;
    let best = records
        .iter()
        .filter(|r| normalized(&r.track_name) == normalized(&best.track_name))
        .filter(|r| normalized(&r.artist_name) == normalized(&best.artist_name))
        // Lyrics timed for a longer or shorter version do not fit this one.
        .filter(|r| !r.instrumental && (r.duration - request.duration_seconds).abs() <= 2.0)
        .filter(|r| {
            r.synced_lyrics
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
        })
        .min_by(|a, b| {
            (a.duration - request.duration_seconds)
                .abs()
                .total_cmp(&(b.duration - request.duration_seconds).abs())
        })
        .unwrap_or(best);
    let variant = LyricsRequest {
        track_name: best.track_name.clone(),
        artist_name: best.artist_name.clone(),
        album_name: None,
        duration_seconds: request.duration_seconds,
    };
    Some((variant, best.clone()))
}

/// Native-script spellings of the verified artist names, at most four.
fn native_artist_names(request: &LyricsRequest, artists: &[String]) -> Vec<String> {
    let mut native: Vec<String> = Vec::new();
    for name in artists.iter().flat_map(|name| spellings(name)) {
        // A name carrying both scripts is searched by its native spelling alone.
        if native.len() < 4
            && crate::search_names::script_spellings(&name).is_none()
            && has_native_script(&name)
            && normalized(&name) != normalized(&request.artist_name)
            && !native
                .iter()
                .any(|old| normalized(old) == normalized(&name))
        {
            native.push(name);
        }
    }
    native
}

/// When no title variant matched, look the verified native-script artist names up in LRCLIB and
/// accept the one song with this runtime ("Red Dragonfly" -> "고추잠자리"). At most four requests:
/// a catalog may list the artist under any one of them.
async fn discover_native_title(
    request: &LyricsRequest,
    artists: &[String],
) -> Option<LyricsResponse> {
    let native = native_artist_names(request, artists);
    if native.is_empty() {
        return None;
    }
    let key = format!(
        "native-title\0{}\0{}",
        request_key(request),
        native
            .iter()
            .map(|n| normalized(n))
            .collect::<Vec<_>>()
            .join("\0")
    );
    if let Ok(entries) = cache().lock() {
        if let Some(entry) = entries
            .get(&key)
            .filter(|e| e.inserted.elapsed() < CACHE_TTL)
        {
            return Some(entry.value.clone()).filter(|v| v.status != "notFound");
        }
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("Burrata/{}", crate::tools::app_version()))
        .build()
        .ok()?;
    let mut records: Vec<ApiRecord> = Vec::new();
    for name in &native {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let mut url = Url::parse(SEARCH_ENDPOINT).expect("static LRCLIB search endpoint");
        url.query_pairs_mut().append_pair("q", name);
        let Ok(mut reply) = client.get(url).send().await else {
            continue;
        };
        if !reply.status().is_success() {
            continue;
        }
        let Some(bytes) = read_bounded_body(&mut reply).await else {
            continue;
        };
        if let Ok(mut page) = serde_json::from_slice::<Vec<ApiRecord>>(&bytes) {
            page.truncate(100);
            records.extend(page);
        }
    }
    let result = native_title_match(request, &native, &records)
        .map(|(variant, record)| classify_record(&variant, record))
        .filter(|r| matches!(r.status.as_str(), "synced" | "unsynced"));
    if let Ok(mut entries) = cache().lock() {
        if entries.len() < CACHE_LIMIT {
            entries.insert(
                key,
                Cached {
                    inserted: Instant::now(),
                    value: result.clone().unwrap_or_else(|| response("notFound")),
                },
            );
        }
    }
    result
}

/// The lyrics kept with a track's own file (sidecar `.lrc` or embedded tag), for a
/// caller already authorized to play that exact listing. No lookup, no remembered choice.
pub async fn stored_lyrics(store: &crate::Store, track_id: &str) -> Option<LyricsResponse> {
    let track = store.get_track(track_id).ok()??;
    let request = LyricsRequest {
        track_name: track.title,
        artist_name: track.artist,
        album_name: track.album,
        duration_seconds: track.duration_seconds?,
    };
    if !valid_request(&request) {
        return None;
    }
    local_lyrics(store, track_id, &track.local_path?, &request).await
}

async fn local_lyrics(
    store: &crate::Store,
    track_id: &str,
    selected_path: &str,
    request: &LyricsRequest,
) -> Option<LyricsResponse> {
    let track = store.get_track(track_id).ok()??;
    if track.playback_range.is_some()
        || normalized(&track.title) != normalized(&request.track_name)
        || normalized(&track.artist) != normalized(&request.artist_name)
        || track
            .duration_seconds
            .is_none_or(|d| (d - request.duration_seconds).abs() > 2.0)
    {
        return None;
    }
    let asset = store.get_asset_by_path(selected_path).ok()??;
    if asset.recording_id != track_id {
        return None;
    }
    let raw = crate::local_lyrics::read(&asset).await?;
    let mut result = classify_record(
        request,
        ApiRecord {
            track_name: request.track_name.clone(),
            artist_name: request.artist_name.clone(),
            album_name: request.album_name.clone(),
            duration: request.duration_seconds,
            instrumental: false,
            synced_lyrics: Some(raw.text.clone()),
            plain_lyrics: (!raw.sidecar).then_some(raw.text),
        },
    );
    if !matches!(result.status.as_str(), "synced" | "unsynced") {
        return None;
    }
    result.provider = if raw.sidecar {
        "localLrc"
    } else {
        "embeddedLyrics"
    };
    Some(result)
}

// Call only with the recording-scoped variants returned by lyrics_aliases.
fn verified_variant_shazam_lyrics(requests: &[LyricsRequest]) -> Option<LyricsResponse> {
    requests.iter().find_map(|request| {
        let result = shazam_fallback(request, response("notFound"));
        (result.provider == "shazam").then_some(result)
    })
}

fn matching_variant_record(
    requests: &[LyricsRequest],
    record: ApiRecord,
) -> Option<LyricsResponse> {
    let request = requests
        .iter()
        .find(|request| record_matches(request, &record))?;
    Some(classify_record(request, record))
}

async fn search_verified_variants(requests: &[LyricsRequest]) -> LyricsResponse {
    let key = format!(
        "verified-aliases\0{}",
        requests
            .iter()
            .map(request_key)
            .collect::<Vec<_>>()
            .join("\0")
    );
    if let Ok(entries) = cache().lock() {
        if let Some(entry) = entries
            .get(&key)
            .filter(|entry| entry.inserted.elapsed() < CACHE_TTL)
        {
            return entry.value.clone();
        }
    }
    let Ok(client) = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("Burrata/{}", crate::tools::app_version()))
        .build()
    else {
        return response("providerUnavailable");
    };
    let mut seen = std::collections::HashSet::new();
    for request in requests
        .iter()
        .filter(|request| seen.insert(normalized(&request.track_name)))
        .take(4)
    {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let mut url = Url::parse(SEARCH_ENDPOINT).expect("static LRCLIB search endpoint");
        url.query_pairs_mut()
            .append_pair("track_name", &request.track_name);
        let Ok(mut reply) = client.get(url).send().await else {
            continue;
        };
        if !reply.status().is_success() {
            continue;
        }
        let Some(bytes) = read_bounded_body(&mut reply).await else {
            continue;
        };
        let Ok(mut records) = serde_json::from_slice::<Vec<ApiRecord>>(&bytes) else {
            continue;
        };
        records.truncate(100);
        records.sort_by(|a, b| {
            record_score(&requests[0], a).total_cmp(&record_score(&requests[0], b))
        });
        if let Some(result) = records
            .into_iter()
            .find_map(|record| matching_variant_record(requests, record))
        {
            if let Ok(mut entries) = cache().lock() {
                entries.retain(|_, entry| entry.inserted.elapsed() < CACHE_TTL);
                if entries.len() >= CACHE_LIMIT {
                    if let Some(old) = entries.keys().next().cloned() {
                        entries.remove(&old);
                    }
                }
                entries.insert(
                    key,
                    Cached {
                        inserted: Instant::now(),
                        value: result.clone(),
                    },
                );
            }
            return result;
        }
    }
    response("notFound")
}

pub fn request_for_current_track(
    snapshot: &Value,
    visible_track: Option<LyricsRequestInput>,
) -> Option<LyricsRequest> {
    if let Some(request) = detected_request(visible_track.as_ref()) {
        return Some(request);
    }
    if let Some(request) = radio_request(snapshot, visible_track.as_ref()) {
        return Some(request);
    }
    let native_active = snapshot.get("engine").and_then(Value::as_str) == Some("native")
        && matches!(
            snapshot.get("status").and_then(Value::as_str),
            Some("playing" | "paused" | "buffering" | "ended")
        );
    if native_active {
        request_from_snapshot(snapshot)
    } else {
        visible_track.and_then(|input| {
            if input
                .playback_range
                .as_ref()
                .is_some_and(|range| !range.is_null())
            {
                None
            } else {
                let identity = inferred_youtube_upload_identity(
                    input.provider.as_deref(),
                    &input.track_name,
                    &input.artist_name,
                );
                Some(LyricsRequest {
                    track_name: identity
                        .as_ref()
                        .map_or(input.track_name.clone(), |(title, _)| title.clone()),
                    artist_name: identity
                        .as_ref()
                        .map_or(input.artist_name.clone(), |(_, artist)| artist.clone()),
                    album_name: input.album_name,
                    duration_seconds: input.duration_seconds,
                })
            }
        })
    }
}

async fn lookup_with_search(
    url: &Url,
    search_url: &Url,
    request: &LyricsRequest,
    deadline: tokio::time::Instant,
) -> LyricsResponse {
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("Burrata/{}", crate::tools::app_version()))
        .build()
    {
        Ok(client) => client,
        Err(_) => return response("providerUnavailable"),
    };
    let mut http_response = match client.get(url.clone()).send().await {
        Ok(response) => response,
        Err(error) => {
            #[cfg(test)]
            eprintln!(
                "LRCLIB request failure: timeout={}, connect={}, builder={}, status={:?}",
                error.is_timeout(),
                error.is_connect(),
                error.is_builder(),
                error.status().map(|status| status.as_u16())
            );
            return search_fallback(&client, search_url, request).await;
        }
    };
    // A busy service gets the plain search alone.
    if http_response.status().is_server_error() {
        return search_fallback(&client, search_url, request).await;
    }
    if http_response.status() == reqwest::StatusCode::NOT_FOUND {
        return search_all_spellings(&client, search_url, request).await;
    }
    if http_response.status() != reqwest::StatusCode::OK
        || http_response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        #[cfg(test)]
        eprintln!(
            "LRCLIB response unavailable: HTTP {}, content_length={:?}",
            http_response.status().as_u16(),
            http_response.content_length()
        );
        return response("providerUnavailable");
    }
    let mut bytes = Vec::new();
    loop {
        match http_response.chunk().await {
            Ok(Some(chunk)) if bytes.len().saturating_add(chunk.len()) <= MAX_RESPONSE_BYTES => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(Some(_)) | Err(_) => return response("providerUnavailable"),
            Ok(None) => break,
        }
    }
    let record: ApiRecord = match serde_json::from_slice(&bytes) {
        Ok(record) => record,
        Err(_) => return response("providerUnavailable"),
    };
    let classified = classify_record(request, record);
    if classified.status == "unmatched" {
        search_all_spellings(&client, search_url, request).await
    } else if classified.status == "unsynced" {
        // Leave time to return the exact text before the caller's deadline.
        let remaining = deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .saturating_sub(Duration::from_millis(50));
        if remaining.is_zero() {
            return classified;
        }
        match tokio::time::timeout(
            remaining.min(Duration::from_secs(4)),
            search_records(&client, search_url, request, true),
        )
        .await
        {
            Ok(found) if found.status == "synced" => found,
            _ => classified,
        }
    } else {
        classified
    }
}

/// Most songs that have words are found by now, and need no other spelling.
const SPELLINGS_AFTER: Duration = Duration::from_millis(300);

/// The names as written, and beside them their other spellings when that has not found the song.
async fn search_all_spellings(
    client: &reqwest::Client,
    endpoint: &Url,
    request: &LyricsRequest,
) -> LyricsResponse {
    let primary = search_fallback(client, endpoint, request);
    tokio::pin!(primary);
    let early = tokio::select! {
        found = &mut primary => Some(found),
        () = tokio::time::sleep(SPELLINGS_AFTER) => None,
    };
    // A service that did not answer, or asked to be left alone, is not asked more.
    if early
        .as_ref()
        .is_some_and(|found| !missing(found) || found.status == "providerUnavailable")
    {
        return early.unwrap_or_else(|| response("notFound"));
    }
    let (primary, (other, seen)) = tokio::join!(
        async {
            match early {
                Some(found) => found,
                None => primary.await,
            }
        },
        crate::lyrics_forms::search(client, endpoint, request)
    );
    match other {
        Some(other)
            if missing(&primary) || (primary.status == "unsynced" && other.status == "synced") =>
        {
            other
        }
        None if missing(&primary) && primary.status != "providerUnavailable" => {
            crate::lyrics_forms::search_tolerant(client, endpoint, request, &seen)
                .await
                .unwrap_or(primary)
        }
        _ => primary,
    }
}

/// The full title with and without the artist; then, for names carrying two scripts, each
/// title spelling with each artist spelling. At most six searches (two for a plain request).
fn search_queries(request: &LyricsRequest) -> Vec<(String, Option<String>)> {
    let mut queries = vec![
        (
            request.track_name.clone(),
            Some(request.artist_name.clone()),
        ),
        (request.track_name.clone(), None),
    ];
    let pick = |text: &str| {
        let mut all = spellings(text);
        if all.len() > 1 {
            all.remove(0);
        }
        all
    };
    let titles = pick(&request.track_name);
    for title in &titles {
        for artist in pick(&request.artist_name) {
            let query = (title.clone(), Some(artist));
            if !queries.contains(&query) {
                queries.push(query);
            }
        }
    }
    queries
}

async fn search_fallback(
    client: &reqwest::Client,
    endpoint: &Url,
    request: &LyricsRequest,
) -> LyricsResponse {
    search_records(client, endpoint, request, false).await
}

async fn search_records(
    client: &reqwest::Client,
    endpoint: &Url,
    request: &LyricsRequest,
    synced_only: bool,
) -> LyricsResponse {
    let mut queries = search_queries(request);
    if synced_only {
        queries.truncate(1);
    }
    let mut reachable = false;
    let mut has_results = false;
    for (title, artist) in queries {
        let mut url = endpoint.clone();
        url.query_pairs_mut()
            .append_pair("track_name", title.trim());
        if let Some(artist) = artist {
            url.query_pairs_mut()
                .append_pair("artist_name", artist.trim());
        }
        let Ok(mut reply) = client.get(url).send().await else {
            continue;
        };
        // A rate limit is not permission to immediately issue a broader query.
        if reply.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return response("providerUnavailable");
        }
        if !reply.status().is_success() {
            continue;
        }
        // Search can return many legitimate lyric documents. Keep a separate
        // bounded array budget instead of rejecting it at the single-item cap.
        let Some(bytes) = read_bounded_body_limit(&mut reply, 1024 * 1024).await else {
            continue;
        };
        let Ok(rows) = serde_json::from_slice::<Vec<Value>>(&bytes) else {
            continue;
        };
        reachable = true;
        has_results |= !rows.is_empty();
        let records = rows
            .into_iter()
            .take(200)
            .filter_map(|row| serde_json::from_value::<ApiRecord>(row).ok())
            .collect::<Vec<_>>();
        if request.duration_seconds == 0. {
            let mut matches = records
                .into_iter()
                .filter(|record| radio_record_matches(request, record))
                .collect::<Vec<_>>();
            matches.sort_by_key(|record| {
                !request
                    .album_name
                    .as_deref()
                    .zip(record.album_name.as_deref())
                    .is_some_and(|(a, b)| normalized(a) == normalized(b))
            });
            if let Some(record) = matches.into_iter().next() {
                return untimed_record(request, record);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        let mut candidates = records
            .iter()
            .filter(|record| record_matches(request, record))
            .cloned()
            .collect::<Vec<_>>();
        candidates.sort_by(|a, b| record_score(request, a).total_cmp(&record_score(request, b)));
        // Keep the existing score order within each format. A nonempty LRC
        // field alone does not establish that the timestamps parse.
        let mut matches = candidates
            .into_iter()
            .map(|record| classify_record(request, record));
        if synced_only {
            return matches
                .find(|result| result.status == "synced")
                .unwrap_or_else(|| response("notFound"));
        }
        if let Some(first) = matches.next() {
            let best = if missing(&first) {
                matches.find(|result| !missing(result)).unwrap_or(first)
            } else {
                first
            };
            if best.status != "unsynced" {
                return best;
            }
            return matches
                .find(|result| result.status == "synced")
                .unwrap_or(best);
        }
        let mut plain = records
            .into_iter()
            .filter(|record| plain_text_record_matches(request, record))
            .collect::<Vec<_>>();
        plain.sort_by(|a, b| record_score(request, a).total_cmp(&record_score(request, b)));
        if let Some(record) = plain.into_iter().next() {
            return untimed_record(request, record);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    response(if has_results {
        "unmatched"
    } else if reachable {
        "notFound"
    } else {
        "providerUnavailable"
    })
}

async fn read_bounded_body(response: &mut reqwest::Response) -> Option<Vec<u8>> {
    read_bounded_body_limit(response, MAX_RESPONSE_BYTES).await
}

pub(crate) async fn read_bounded_body_limit(
    response: &mut reqwest::Response,
    limit: usize,
) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len().saturating_add(chunk.len()) <= limit => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) => return Some(bytes),
        }
    }
}

pub(crate) fn artist_credit_components(value: &str) -> Vec<String> {
    let lower = value.to_lowercase();
    let mut normalized = lower;
    for sep in [
        " featuring ",
        " feat. ",
        " feat ",
        " ft. ",
        " ft ",
        " with ",
        " & ",
        " and ",
        " y ",
        ";",
        ",",
    ] {
        normalized = normalized.replace(sep, "\u{1f}");
    }
    normalized
        .split('\u{1f}')
        .map(|part| {
            part.trim()
                .trim_matches(|ch: char| ch == '(' || ch == ')')
                .to_owned()
        })
        .filter(|part| !part.is_empty())
        .collect()
}

pub(crate) fn complete_artist_credit_matches(request_artist: &str, record_artist: &str) -> bool {
    if normalized(request_artist) == normalized(record_artist) {
        return true;
    }
    let credits = |value: &str| {
        artist_credit_components(value)
            .into_iter()
            .map(|part| normalized(&part))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let requested = credits(request_artist);
    !requested.is_empty() && requested == credits(record_artist)
}

fn artist_matches(request_artist: &str, record_artist: &str) -> bool {
    let returned = normalized(record_artist);
    complete_artist_credit_matches(request_artist, record_artist)
        || artist_credit_components(request_artist)
            .first()
            .is_some_and(|component| normalized(component) == returned)
}

/// Titles are equal when any spelling of one equals any spelling of the other (a name carrying
/// two scripts, such as "고추잠자리 (Red Dragonfly)", has two). In "Artist - Title" text the half
/// that names the requested artist is not a title.
pub(crate) fn title_matches(request: &LyricsRequest, record_title: &str) -> bool {
    let artists = spellings(&request.artist_name);
    let titles = |text: &str| {
        spellings(text)
            .into_iter()
            .enumerate()
            .filter(|(index, part)| {
                *index == 0
                    || !artists
                        .iter()
                        .any(|artist| normalized(artist) == normalized(part))
            })
            .map(|(_, part)| normalized(&part))
            .collect::<Vec<_>>()
    };
    let returned = titles(record_title);
    titles(&request.track_name)
        .iter()
        .any(|wanted| returned.contains(wanted))
}

pub(crate) fn any_spelling(request: &str, record: &str, same: fn(&str, &str) -> bool) -> bool {
    let returned = spellings(record);
    spellings(request)
        .iter()
        .any(|wanted| returned.iter().any(|name| same(wanted, name)))
}

pub fn record_matches(request: &LyricsRequest, record: &ApiRecord) -> bool {
    record.duration.is_finite()
        && (record.duration - request.duration_seconds).abs() <= 2.0
        && title_matches(request, &record.track_name)
        && any_spelling(&request.artist_name, &record.artist_name, artist_matches)
        && (any_spelling(
            &request.artist_name,
            &record.artist_name,
            complete_artist_credit_matches,
        ) || request.album_name.as_deref().is_none_or(|album| {
            record
                .album_name
                .as_deref()
                .is_none_or(|returned| normalized(returned) == normalized(album))
        }))
}

/// Same song and full performer credit can supply text when a nearby version
/// has a slightly different runtime. This never authorizes lyric timestamps.
pub fn plain_text_record_matches(request: &LyricsRequest, record: &ApiRecord) -> bool {
    request.duration_seconds >= 60.
        && record.duration.is_finite()
        && (record.duration - request.duration_seconds).abs() <= 8.
        && (record.duration - request.duration_seconds).abs() / request.duration_seconds <= 0.06
        && title_matches(request, &record.track_name)
        && any_spelling(
            &request.artist_name,
            &record.artist_name,
            complete_artist_credit_matches,
        )
        && !record.instrumental
}

/// Caller either verified a text-only same-performer match or obtained an
/// explicit choice. Source timestamps never cross into another performance.
pub fn untimed_record(request: &LyricsRequest, mut record: ApiRecord) -> LyricsResponse {
    record.plain_lyrics = record
        .plain_lyrics
        .clone()
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            record.synced_lyrics.as_ref().map(|text| {
                parse_lrc(text)
                    .into_iter()
                    .map(|line| line.text)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        });
    record.synced_lyrics = None;
    let chosen = LyricsRequest {
        track_name: record.track_name.clone(),
        artist_name: record.artist_name.clone(),
        album_name: record.album_name.clone(),
        duration_seconds: record.duration,
    };
    let mut result = classify_record(&chosen, record);
    if let Some(matched) = result.matched.as_mut() {
        matched.duration_delta_seconds =
            (matched.duration_seconds - request.duration_seconds).abs();
    }
    result
}

pub(crate) fn record_score(request: &LyricsRequest, record: &ApiRecord) -> f64 {
    let album_penalty = request
        .album_name
        .as_deref()
        .zip(record.album_name.as_deref())
        .map_or(0.0, |(expected, returned)| {
            if normalized(expected) == normalized(returned) {
                0.0
            } else {
                100.0
            }
        });
    let artist_penalty = if normalized(&request.artist_name) == normalized(&record.artist_name) {
        0.0
    } else {
        0.25
    };
    album_penalty + artist_penalty + (record.duration - request.duration_seconds).abs()
}

pub fn classify_record(request: &LyricsRequest, record: ApiRecord) -> LyricsResponse {
    if !record_matches(request, &record) {
        return response("unmatched");
    }
    let matched = LyricsMatch {
        track_name: record.track_name,
        artist_name: record.artist_name,
        album_name: record.album_name,
        duration_seconds: record.duration,
        duration_delta_seconds: (record.duration - request.duration_seconds).abs(),
    };
    if record.instrumental {
        return LyricsResponse {
            status: "instrumental".into(),
            provider: "lrclib",
            source_hash: None,
            matched: Some(matched),
            lines: None,
            plain_lyrics: None,
            source_offset_seconds: None,
        };
    }
    if let Some(raw) = record
        .synced_lyrics
        .filter(|lyrics| !lyrics.trim().is_empty() && lyrics.len() <= MAX_LYRICS_BYTES)
    {
        let Ok(source_offset_seconds) = lrc_offset(&raw) else {
            return response("unavailable");
        };
        let lines = parse_lrc(&raw);
        if !lines.is_empty() {
            let source_hash = source_hash_for_lines(&lines);
            return LyricsResponse {
                status: "synced".into(),
                provider: "lrclib",
                source_hash: Some(source_hash),
                matched: Some(matched),
                lines: Some(lines),
                plain_lyrics: None,
                source_offset_seconds,
            };
        }
    }
    if let Some(plain) = record
        .plain_lyrics
        .filter(|lyrics| !lyrics.trim().is_empty() && lyrics.len() <= MAX_LYRICS_BYTES)
    {
        let lines = parse_plain_lines(&plain);
        let source_hash = source_hash_for_lines(&lines);
        return LyricsResponse {
            status: "unsynced".into(),
            provider: "lrclib",
            source_hash: Some(source_hash),
            matched: Some(matched),
            lines: Some(lines),
            plain_lyrics: Some(plain),
            source_offset_seconds: None,
        };
    }
    response("notFound")
}

// LRC positive offsets advance the display clock; preserve the original
// source timestamps and stable IDs instead of rewriting them.
fn lrc_offset(raw: &str) -> Result<Option<f64>, ()> {
    let mut offset = None;
    for line in raw.lines().take(MAX_LINES) {
        let line = line.trim().trim_start_matches('\u{feff}');
        let Some(tag) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
            continue;
        };
        let Some((key, value)) = tag.split_once(':') else {
            continue;
        };
        if !key.eq_ignore_ascii_case("offset") {
            continue;
        }
        let milliseconds = value.trim().parse::<i64>().map_err(|_| ())?;
        if !(-300_000..=300_000).contains(&milliseconds)
            || offset.is_some_and(|previous| previous != milliseconds)
        {
            return Err(());
        }
        offset = Some(milliseconds);
    }
    Ok(offset.map(|milliseconds| milliseconds as f64 / 1000.0))
}

pub fn parse_lrc(raw: &str) -> Vec<LyricsLine> {
    if raw.len() > MAX_LYRICS_BYTES {
        return Vec::new();
    }
    parse_timed_lines(raw)
}

pub(crate) fn pasted(text: &str) -> LyricsResponse {
    let raw = text.trim_start_matches('\u{feff}');
    let mut lines = parse_timed_lines(raw);
    let synced = !lines.is_empty();
    if !synced {
        lines = parse_plain_lines(raw);
    }
    LyricsResponse {
        provider: "pasted",
        source_hash: Some(source_hash_for_lines(&lines)),
        lines: Some(lines),
        plain_lyrics: (!synced).then(|| raw.to_owned()),
        source_offset_seconds: if synced {
            lrc_offset(raw).ok().flatten()
        } else {
            None
        },
        ..response(if synced { "synced" } else { "unsynced" })
    }
}

fn parse_timed_lines(raw: &str) -> Vec<LyricsLine> {
    let mut lines = Vec::new();
    let mut duplicate_ordinals: HashMap<(u64, String), usize> = HashMap::new();
    for raw_line in raw.lines().take(MAX_LINES) {
        let mut rest = raw_line.trim_start();
        let mut timestamps = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some((stamp, after_close)) = after_open.split_once(']') else {
                break;
            };
            let Some(seconds) = parse_timestamp(stamp) else {
                break;
            };
            timestamps.push(seconds);
            rest = after_close;
            if timestamps.len() >= 10 {
                break;
            }
        }
        let text = rest.trim();
        if text.is_empty() || text.len() > 1200 || text.chars().any(char::is_control) {
            continue;
        }
        for time_seconds in timestamps {
            let key = (time_seconds.to_bits(), text.to_owned());
            let ordinal = duplicate_ordinals.entry(key).or_default();
            let id = stable_line_id(Some(time_seconds), text, *ordinal);
            *ordinal += 1;
            lines.push(LyricsLine {
                id,
                time_seconds: Some(time_seconds),
                text: text.to_owned(),
            });
            if lines.len() >= MAX_LINES {
                return lines;
            }
        }
    }
    lines.sort_by(|a, b| {
        a.time_seconds
            .unwrap_or_default()
            .total_cmp(&b.time_seconds.unwrap_or_default())
    });
    lines
}

fn parse_plain_lines(raw: &str) -> Vec<LyricsLine> {
    let mut duplicate_ordinals: HashMap<String, usize> = HashMap::new();
    raw.split('\n')
        .take(MAX_LINES)
        .map(|raw_line| {
            let text = raw_line.strip_suffix('\r').unwrap_or(raw_line).to_owned();
            let ordinal = duplicate_ordinals.entry(text.clone()).or_default();
            let line = LyricsLine {
                id: stable_line_id(None, &text, *ordinal),
                time_seconds: None,
                text,
            };
            *ordinal += 1;
            line
        })
        .collect()
}

fn digest_hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn stable_line_id(time_seconds: Option<f64>, text: &str, duplicate_ordinal: usize) -> String {
    let mut hash = Sha256::new();
    hash.update(b"burrata-lyrics-line-v2\0");
    match time_seconds {
        Some(seconds) => {
            hash.update([1]);
            hash.update(seconds.to_bits().to_le_bytes());
        }
        None => hash.update([0]),
    }
    hash.update((duplicate_ordinal as u64).to_le_bytes());
    hash.update(text.as_bytes());
    format!("line-{}", &digest_hex(hash.finalize())[..20])
}

pub fn source_hash_for_lines(lines: &[LyricsLine]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"burrata-lyrics-document-v2\0");
    for line in lines {
        hash.update((line.id.len() as u64).to_le_bytes());
        hash.update(line.id.as_bytes());
        match line.time_seconds {
            Some(seconds) => {
                hash.update([1]);
                hash.update(seconds.to_bits().to_le_bytes());
            }
            None => hash.update([0]),
        }
        hash.update((line.text.len() as u64).to_le_bytes());
        hash.update(line.text.as_bytes());
    }
    digest_hex(hash.finalize())
}

/// UI JSON transports can round a binary float by a few ulps. Accept only
/// that timestamp noise, while binding the displayed text to the authoritative
/// source hash, stable line identities, exact text, and exact ordering.
pub fn displayed_document_matches(
    current: &LyricsResponse,
    source_hash: &str,
    received: &[LyricsLine],
) -> bool {
    if current.source_hash.as_deref() != Some(source_hash)
        || !matches!(current.status.as_str(), "synced" | "unsynced")
    {
        return false;
    }
    let Some(canonical) = current.lines.as_ref() else {
        return false;
    };
    canonical.len() == received.len()
        && validate_source_document(source_hash, canonical)
        && canonical.iter().zip(received).all(|(a, b)| {
            a.id == b.id
                && a.text == b.text
                && match (a.time_seconds, b.time_seconds) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-9,
                    _ => false,
                }
        })
}

pub fn validate_source_document(source_hash: &str, lines: &[LyricsLine]) -> bool {
    if lines.is_empty() || lines.len() > MAX_LINES || source_hash.len() != 64 {
        return false;
    }
    let mut duplicate_ordinals: HashMap<(Option<u64>, String), usize> = HashMap::new();
    for line in lines {
        let valid_time = line
            .time_seconds
            .is_none_or(|seconds| seconds.is_finite() && seconds >= 0.0);
        let valid_text = (line.time_seconds.is_none() || !line.text.trim().is_empty())
            && line.text.len() <= 1200
            && !line.text.chars().any(char::is_control);
        if !valid_time || !valid_text {
            return false;
        }
        let key = (line.time_seconds.map(f64::to_bits), line.text.clone());
        let ordinal = duplicate_ordinals.entry(key).or_default();
        if line.id != stable_line_id(line.time_seconds, &line.text, *ordinal) {
            return false;
        }
        *ordinal += 1;
    }
    source_hash_for_lines(lines) == source_hash
}

fn parse_timestamp(stamp: &str) -> Option<f64> {
    let parts = stamp.split(':').collect::<Vec<_>>();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [minutes, seconds] => (0.0, minutes.parse::<u64>().ok()?, *seconds),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()? as f64,
            minutes.parse::<u64>().ok()?,
            *seconds,
        ),
        _ => return None,
    };
    let seconds = seconds.parse::<f64>().ok()?;
    if minutes >= 60 || !(0.0..60.0).contains(&seconds) || !seconds.is_finite() {
        return None;
    }
    let value = hours * 3600.0 + minutes as f64 * 60.0 + seconds;
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    async fn lookup_sui_generis_with_local_search(
        search_status: u16,
        search_body: &str,
        expected_search_requests: usize,
    ) -> super::LyricsResponse {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let search_body = search_body.to_owned();
        let server = tokio::spawn(async move {
            for index in 0..=expected_search_requests {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0u8; 8192];
                let count = socket.read(&mut bytes).await.unwrap();
                let incoming = String::from_utf8_lossy(&bytes[..count]);
                if index == 0 {
                    assert!(
                        incoming.starts_with("GET /get?"),
                        "unexpected exact query: {incoming}"
                    );
                    assert!(incoming.contains("track_name=Cuando+Ya+Me+Empiece+a+Quedar+Solo"));
                    assert!(incoming.contains("artist_name=Sui+Generis"));
                } else if index == 1 {
                    assert!(
                        incoming.starts_with("GET /search?"),
                        "unexpected search query: {incoming}"
                    );
                    assert!(incoming.contains("track_name=Cuando+Ya+Me+Empiece+a+Quedar+Solo"));
                    assert!(incoming.contains("artist_name=Sui+Generis"));
                } else if index == 2 {
                    assert!(
                        incoming.starts_with("GET /search?"),
                        "unexpected broad search query: {incoming}"
                    );
                    assert!(incoming.contains("track_name=Cuando+Ya+Me+Empiece+a+Quedar+Solo"));
                    assert!(!incoming.contains("artist_name="));
                }

                let (status, body) = if index == 0 {
                    (
                        "503 Service Unavailable",
                        "temporary lookup failure".to_owned(),
                    )
                } else {
                    let status = match search_status {
                        200 => "200 OK",
                        429 => "429 Too Many Requests",
                        _ => "500 Internal Server Error",
                    };
                    (status, search_body.clone())
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });

        let snapshot = serde_json::json!({
            "engine":"native", "status":"playing",
            "track":{"id":"youtube:3KDKLR7D5-4","provider":"youtube","providerId":"3KDKLR7D5-4",
                "title":"Sui Generis - Cuando Ya Me Empiece a Quedar Solo (Official Audio)",
                "artist":"","durationSeconds":231.0}
        });
        let request =
            super::request_from_snapshot(&snapshot).expect("official upload identity parses");
        assert_eq!(request.track_name, "Cuando Ya Me Empiece a Quedar Solo");
        assert_eq!(request.artist_name, "Sui Generis");
        let get = url::Url::parse(&format!("http://{address}/get")).unwrap();
        let search = url::Url::parse(&format!("http://{address}/search")).unwrap();
        let key = super::request_key(&request);
        super::cache().lock().unwrap().insert(
            key.clone(),
            super::Cached {
                inserted: std::time::Instant::now(),
                value: super::response("private"),
            },
        );
        let result = super::public_lyrics_at(&request, get, &search, LOOKUP_BUDGET).await;
        assert_eq!(
            super::cache()
                .lock()
                .unwrap()
                .remove(&key)
                .unwrap()
                .value
                .status,
            "private"
        );
        assert_ne!(result.status, "private");
        server.await.unwrap();
        result
    }

    #[tokio::test]
    async fn sui_generis_corrected_lyrics_query_covers_success_no_result_and_provider_error() {
        let success = lookup_sui_generis_with_local_search(
            200,
            &serde_json::json!([{
                "trackName":"Cuando Ya Me Empiece a Quedar Solo",
                "artistName":"Sui Generis",
                "albumName":"Confesiones de invierno",
                "duration":231.0,
                "instrumental":false,
                "plainLyrics":"Synthetic matching lyrics for the official upload"
            }])
            .to_string(),
            1,
        )
        .await;
        assert_eq!(success.status, "unsynced");
        assert_eq!(
            success.matched.as_ref().unwrap().track_name,
            "Cuando Ya Me Empiece a Quedar Solo"
        );
        assert_eq!(success.matched.as_ref().unwrap().artist_name, "Sui Generis");
        assert_eq!(
            success.plain_lyrics.as_deref(),
            Some("Synthetic matching lyrics for the official upload")
        );

        let no_result = lookup_sui_generis_with_local_search(200, "[]", 2).await;
        assert_eq!(no_result.status, "notFound");
        assert!(no_result.plain_lyrics.is_none());

        let provider_error = lookup_sui_generis_with_local_search(429, "rate limited", 1).await;
        assert_eq!(provider_error.status, "providerUnavailable");
        assert!(provider_error.plain_lyrics.is_none());
    }

    #[test]
    fn saved_autoplay_artist_supplies_a_valid_native_lyrics_request() {
        let saved = crate::models::Track {
            id: "youtube:u_TSn1iO-hg".into(),
            provider: "youtube".into(),
            provider_id: "u_TSn1iO-hg".into(),
            source_url: "https://music.youtube.com/watch?v=u_TSn1iO-hg".into(),
            title: "Qué Es Lo Que Pasa".into(),
            artist: "Macha Y El Bloque Depresivo, Vicente Cifuentes".into(),
            duration_seconds: Some(232.),
            ..Default::default()
        };
        let mut autoplay = saved.clone();
        autoplay.artist.clear();
        autoplay.duration_seconds = Some(233.);
        autoplay.provenance = serde_json::json!({"sourceKind":"youtubeRadio"});
        let raw = serde_json::json!({"engine":"native","status":"paused","duration":233.,"track":autoplay});
        assert!(!valid_request(
            &request_for_current_track(&raw, None).unwrap()
        ));
        let projected =
            crate::lyrics_autoplay_metadata::with_saved_metadata(raw.clone(), Some(&saved));
        let request = request_for_current_track(&projected, None).unwrap();
        assert!(valid_request(&request));
        assert_eq!(request.artist_name, saved.artist);
        assert_eq!(request.track_name, saved.title);
        assert_eq!(request.duration_seconds, 233.);
        assert_eq!(raw["track"]["artist"], "");
    }

    #[test]
    fn youtube_autoplay_live_caption_supplies_lyrics_query_without_mutating_snapshot() {
        let snapshot = serde_json::json!({"status":"playing","trackId":"youtube:fr1AFMoBDEw","duration":383.0,
            "track":{"id":"youtube:fr1AFMoBDEw","provider":"youtube","title":"Macha Y El Bloque Depresivo - Regresa (live Opéra de Lyon)","artist":"","durationSeconds":383.0}});
        let request = request_from_snapshot(&snapshot).unwrap();
        assert_eq!(request.track_name, "Regresa");
        assert_eq!(request.artist_name, "Macha Y El Bloque Depresivo");
        assert!(valid_request(&request));
        assert_eq!(snapshot["track"]["artist"], "");
        let mut known = snapshot.clone();
        known["track"]["artist"] = serde_json::json!("Known catalog artist");
        assert_eq!(
            request_from_snapshot(&known).unwrap().artist_name,
            "Known catalog artist"
        );
    }

    #[test]
    fn existing_shazam_lyrics_are_an_identity_scoped_unsynced_fallback() {
        let source = serde_json::json!({"key":"999123456789", "title":"Synthetic fallback title", "subtitle":"Synthetic fallback artist", "sections":[{"type":"LYRICS", "text":["Synthetic first paragraph", "", "Synthetic second paragraph"]}]});
        super::retain_shazam_lyrics(&source);
        let mut request = super::LyricsRequest {
            track_name: "Synthetic fallback title".into(),
            artist_name: "Synthetic fallback artist".into(),
            album_name: None,
            duration_seconds: 180.0,
        };
        let result = super::shazam_fallback(&request, super::response("notFound"));
        assert_eq!(result.provider, "shazam");
        assert_eq!(result.status, "unsynced");
        let lines = result.lines.as_ref().unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| line.time_seconds.is_none()));
        assert!(super::validate_source_document(
            result.source_hash.as_deref().unwrap(),
            lines
        ));
        assert_eq!(
            super::shazam_fallback(&request, super::response("instrumental")).status,
            "instrumental"
        );
        request.artist_name = "Wrong artist".into();
        assert_eq!(
            super::shazam_fallback(&request, super::response("notFound")).provider,
            "lrclib"
        );
        request.artist_name = "Synthetic fallback artist".into();
        request.track_name += " live";
        assert_eq!(
            super::shazam_fallback(&request, super::response("notFound")).provider,
            "lrclib"
        );
    }

    #[test]
    fn malformed_shazam_lyrics_are_not_retained() {
        let mut source = serde_json::json!({"key":"999123456788", "title":"Synthetic invalid lyric", "subtitle":"Synthetic invalid artist", "sections":[{"type":"LYRICS","text":["valid",false]}]});
        super::retain_shazam_lyrics(&source);
        let request = super::LyricsRequest {
            track_name: "Synthetic invalid lyric".into(),
            artist_name: "Synthetic invalid artist".into(),
            album_name: None,
            duration_seconds: 180.0,
        };
        assert_eq!(
            super::shazam_fallback(&request, super::response("notFound")).provider,
            "lrclib"
        );
        source["sections"][0]["text"] = serde_json::json!(["oversized".repeat(10000)]);
        super::retain_shazam_lyrics(&source);
        assert_eq!(
            super::shazam_fallback(&request, super::response("notFound")).provider,
            "lrclib"
        );
    }

    use super::*;
    #[test]
    fn displayed_timed_lyrics_survive_json_rounding_without_accepting_a_changed_document() {
        let record:ApiRecord=serde_json::from_value(serde_json::json!({"trackName":"Example Song","artistName":"Example Artist","albumName":"Example Album","duration":180,"instrumental":false,"syncedLyrics":"[01:30.21]Synthetic first line\n[01:31.29]Synthetic next line"})).unwrap();
        let doc = classify_record(&request(), record);
        let canonical = doc.lines.as_ref().unwrap();
        let received: Vec<LyricsLine> =
            serde_json::from_str(&serde_json::to_string(canonical).unwrap()).unwrap();
        assert_ne!(
            canonical, &received,
            "fixture reproduces the real JSON float precision mismatch"
        );
        let hash = doc.source_hash.as_deref().unwrap();
        assert!(displayed_document_matches(&doc, hash, &received));
        let mut changed = received.clone();
        changed[0].text.push('!');
        assert!(!displayed_document_matches(&doc, hash, &changed));
        let mut changed = received.clone();
        changed[0].time_seconds = Some(changed[0].time_seconds.unwrap() + 0.01);
        assert!(!displayed_document_matches(&doc, hash, &changed));
        let mut changed = received.clone();
        changed[0].id.push('x');
        assert!(!displayed_document_matches(&doc, hash, &changed));
        let mut changed = received.clone();
        changed.reverse();
        assert!(!displayed_document_matches(&doc, hash, &changed));
        assert!(!displayed_document_matches(
            &doc,
            &"f".repeat(64),
            &received
        ));
        assert!(validate_source_document(hash, canonical));
    }

    #[test]
    fn real_lrclib_response_can_include_both_name_and_track_name() {
        let record: ApiRecord = serde_json::from_value(serde_json::json!({
            "id":123, "name":"Provider display name", "trackName":"Example Song",
            "artistName":"Example Artist", "albumName":"Example Album", "duration":180,
            "instrumental":false, "syncedLyrics":"[00:01.00] Synthetic line", "plainLyrics":"Synthetic line",
            "hasWordSync":false, "lyricsfile":"ignored provider-specific document"
        })).unwrap();
        assert_eq!(record.track_name, "Example Song");
        assert_eq!(classify_record(&request(), record).status, "synced");
    }
    async fn lookup_example(
        request: &LyricsRequest,
        exact: Option<Value>,
        rows: Value,
        expected_requests: usize,
    ) -> LyricsResponse {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut requests = 0;
        let server = async {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0u8; 4096];
                let n = socket.read(&mut bytes).await.unwrap();
                let incoming = String::from_utf8_lossy(&bytes[..n]);
                requests += 1;
                let (status, body) = if requests == 1 {
                    assert!(incoming.starts_with("GET /get"));
                    match &exact {
                        Some(record) => ("200 OK", record.to_string()),
                        None => (
                            "503 Service Unavailable",
                            "temporary backend failure".to_string(),
                        ),
                    }
                } else {
                    assert!(incoming.starts_with("GET /search"));
                    assert!(incoming.contains("artist_name=Example+Artist"));
                    ("200 OK", rows.to_string())
                };
                let reply=format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len());
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        };
        let get = Url::parse(&format!("http://{address}/get")).unwrap();
        let search = Url::parse(&format!("http://{address}/search")).unwrap();
        let result = tokio::select! {
            result = public_lyrics_at(request, get, &search, LOOKUP_BUDGET) => result,
            _ = server => unreachable!(),
        };
        assert_eq!(requests, expected_requests);
        result
    }

    #[tokio::test]
    async fn unusable_closest_search_row_does_not_hide_synced_runner_up() {
        let valid = serde_json::json!({"trackName":"Example Song","artistName":"Example Artist","duration":181,"instrumental":false,"syncedLyrics":"[00:01.00] Timed"});
        for raw in ["[offset:bad]\n[00:01.00] Broken", ""] {
            let mut bad = valid.clone();
            bad["duration"] = serde_json::json!(180);
            bad["syncedLyrics"] = serde_json::json!(raw);
            let found = lookup_example(&request(), None, serde_json::json!([bad, valid]), 2).await;
            assert_eq!(found.status, "synced");
            assert_eq!(found.matched.unwrap().duration_seconds, 181.);
        }
    }

    #[tokio::test]
    async fn exact_endpoint_503_falls_back_to_qualified_search_and_ignores_a_bad_row() {
        let result = lookup_example(&request(), None, serde_json::json!([
                    {"bad":"provider row without required fields"},
                    {"trackName":"Example Song","artistName":"Wrong Artist","duration":180,"instrumental":false,"plainLyrics":"Wrong source"},
                    {"trackName":"Example Song","artistName":"Example Artist","duration":180,"instrumental":false,"syncedLyrics":"[00:01.00] Synthetic matching line","plainLyrics":"Synthetic matching line"}
                ]), 2).await;
        assert_eq!(result.status, "synced");
        assert_eq!(result.matched.unwrap().artist_name, "Example Artist");
    }

    #[tokio::test]
    async fn exact_plain_only_yields_to_valid_synced_search_results() {
        let plain = serde_json::json!({"trackName":"Example Song","artistName":"Example Artist","duration":180,"instrumental":false,"plainLyrics":"Exact"});
        let mut synced = plain.clone();
        synced["syncedLyrics"] = serde_json::json!("[00:01.00] Timed");
        let mut live = synced.clone();
        live["trackName"] = serde_json::json!("Example Song (Live)");
        let mut long = synced.clone();
        long["duration"] = serde_json::json!(183);
        let radio = radio_recording_request(&serde_json::json!({
            "radioLyrics": {"title":"Example Song","artist":"Example Artist","durationSeconds":180}
        }))
        .unwrap();
        let exact = lookup_example(&radio, Some(synced.clone()), serde_json::json!([]), 1).await;
        assert_eq!(exact.status, "synced");
        let invalid = serde_json::json!([live, long]);
        let kept = lookup_example(&radio, Some(plain.clone()), invalid, 2).await;
        assert_eq!(kept.status, "unsynced");
        assert_eq!(kept.plain_lyrics.as_deref(), Some("Exact"));

        synced["duration"] = serde_json::json!(181);
        let rows = serde_json::json!([plain, live, long, synced]);
        let upgraded = lookup_example(&radio, Some(plain), rows, 2).await;
        assert_eq!(upgraded.status, "synced");
        assert_eq!(upgraded.matched.unwrap().duration_seconds, 181.);
    }

    #[tokio::test]
    #[ignore = "Explicit live Buck Owens lyric lookup; sends metadata only"]
    async fn live_buck_owens_automatically_returns_lyrics_with_safe_timing() {
        let result = get_current_track_lyrics(LyricsRequest {
            track_name: "Truck Drivin' Man".into(),
            artist_name: "Buck Owens".into(),
            album_name: None,
            duration_seconds: 156.933,
        })
        .await;
        assert!(
            matches!(result.status.as_str(), "synced" | "unsynced"),
            "{}",
            result.status
        );
        let matched = result.matched.unwrap();
        assert_eq!(matched.artist_name, "Buck Owens");
        if matched.duration_delta_seconds > 2. {
            assert_eq!(result.status, "unsynced");
            assert!(result
                .lines
                .unwrap()
                .iter()
                .all(|line| line.time_seconds.is_none()));
        }
    }

    #[tokio::test]
    #[ignore = "Explicit live LRCLIB check for reported Paper Wings; never prints lyric text"]
    async fn live_paper_wings_recovers_matching_timed_lyrics() {
        let request = LyricsRequest {
            track_name: "Paper Wings".into(),
            artist_name: "Gillian Welch".into(),
            album_name: None,
            duration_seconds: 236.,
        };
        let result = get_current_track_lyrics(request).await;
        assert_eq!(result.status, "synced");
        assert_eq!(result.matched.unwrap().artist_name, "Gillian Welch");
        assert!(result.lines.unwrap().len() > 5);
    }

    #[tokio::test]
    #[ignore = "Explicit live LRCLIB availability check; does not print lyric text"]
    async fn live_reported_nunca_recording_returns_matching_synced_lyrics() {
        let request = LyricsRequest {
            track_name: "Nunca vas a comprender".into(),
            artist_name: "Rita Payés & Elisabeth Roma".into(),
            album_name: Some("Como la piel".into()),
            duration_seconds: 244.631,
        };
        let result = get_current_track_lyrics(request.clone()).await;
        assert_eq!(result.status, "synced");
        let matched = result.matched.as_ref().expect("matched recording metadata");
        assert!(artist_matches(&request.artist_name, &matched.artist_name));
        assert!(matched.duration_delta_seconds <= 2.0);
        assert!(result.source_hash.is_some());
        assert!(result.lines.as_ref().is_some_and(|lines| !lines.is_empty()));
        eprintln!("Live reported lyrics: synced, matching performers, duration delta {:.3}s, {} timed lines; text omitted", matched.duration_delta_seconds, result.lines.as_ref().unwrap().len());
    }

    #[test]
    fn verified_cyrillic_variant_still_requires_artist_and_duration_match() {
        let mut alias = request();
        alias.track_name = "Калиманку Денку".into();
        alias.artist_name = "Хор".into();
        let mut candidate = record();
        candidate.track_name = alias.track_name.clone();
        candidate.artist_name = alias.artist_name.clone();
        assert!(matching_variant_record(&[request()], candidate.clone()).is_none());
        assert!(matching_variant_record(&[alias.clone()], candidate.clone()).is_some());
        candidate.artist_name = "Other choir".into();
        assert!(matching_variant_record(&[alias.clone()], candidate.clone()).is_none());
        candidate.artist_name = alias.artist_name.clone();
        candidate.duration = 240.0;
        assert!(matching_variant_record(&[alias], candidate).is_none());
    }

    #[test]
    fn source_offset_preserves_timestamps_and_rejects_ambiguous_tags() {
        let mut source = record();
        source.synced_lyrics = Some("[offset:+1500]\n[00:02.50] Synthetic line".into());
        let result = classify_record(&request(), source);
        assert_eq!(result.source_offset_seconds, Some(1.5));
        assert_eq!(result.lines.unwrap()[0].time_seconds, Some(2.5));
        assert_eq!(lrc_offset("[offset:-500]"), Ok(Some(-0.5)));
        assert_eq!(lrc_offset("[offset:500]\n[offset:500]"), Ok(Some(0.5)));
        for raw in [
            "[offset:500]\n[offset:600]",
            "[offset:NaN]",
            "[offset:300001]",
            "[offset:9223372036854775808]",
        ] {
            assert!(lrc_offset(raw).is_err());
        }
    }

    #[test]
    fn verified_aliases_reuse_existing_shazam_lyrics_without_recognition() {
        let source = serde_json::json!({"key":"999123456780", "title":"Synthetic alias lyric", "subtitle":"Синтетический хор", "sections":[{"type":"LYRICS","text":["Synthetic cached paragraph"]}]});
        retain_shazam_lyrics(&source);
        let original = LyricsRequest {
            track_name: "Synthetic alias lyric".into(),
            artist_name: "Synthetic transliterated choir".into(),
            album_name: None,
            duration_seconds: 180.0,
        };
        assert!(verified_variant_shazam_lyrics(&[original.clone()]).is_none());
        let mut verified_alias = original.clone();
        verified_alias.artist_name = "Синтетический хор".into();
        let result = verified_variant_shazam_lyrics(&[original, verified_alias]).unwrap();
        assert_eq!(result.provider, "shazam");
        assert_eq!(result.status, "unsynced");
    }

    fn request() -> LyricsRequest {
        LyricsRequest {
            track_name: "Example Song".into(),
            artist_name: "Example Artist".into(),
            album_name: Some("Example Album".into()),
            duration_seconds: 180.0,
        }
    }

    fn record() -> ApiRecord {
        ApiRecord {
            track_name: "Example Song".into(),
            artist_name: "Example Artist".into(),
            album_name: Some("Example Album".into()),
            duration: 181.5,
            instrumental: false,
            synced_lyrics: Some("[00:02.50] First line\n[01:03.25] Second line".into()),
            plain_lyrics: Some("First line\nSecond line".into()),
        }
    }

    #[test]
    fn exact_metadata_and_duration_return_absolute_timestamps() {
        let value = classify_record(&request(), record());
        assert_eq!(value.status, "synced");
        assert_eq!(value.matched.as_ref().unwrap().duration_delta_seconds, 1.5);
        let lines = value.lines.as_ref().unwrap();
        assert!(validate_source_document(
            value.source_hash.as_deref().unwrap(),
            lines
        ));
        let wire = serde_json::to_value(&value).unwrap();
        assert!(wire.get("match").is_some());
        assert!(wire.get("matched").is_none());
        assert!(wire.get("sourceHash").and_then(Value::as_str).is_some());
        assert!(wire["lines"][0]["id"]
            .as_str()
            .unwrap()
            .starts_with("line-"));
        assert_eq!(
            value
                .lines
                .unwrap()
                .iter()
                .map(|line| line.time_seconds)
                .collect::<Vec<_>>(),
            vec![Some(2.5), Some(63.25)]
        );
    }

    #[test]
    fn unsynced_plain_lyrics_keep_order_blank_paragraphs_and_stable_document_identity() {
        let mut value = record();
        value.synced_lyrics = None;
        value.plain_lyrics = Some("first paragraph\n\nsecond paragraph\n".into());
        let response = classify_record(&request(), value);
        assert_eq!(response.status, "unsynced");
        let lines = response.lines.as_ref().unwrap();
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            vec!["first paragraph", "", "second paragraph", ""]
        );
        assert!(lines.iter().all(|line| line.time_seconds.is_none()));
        assert_ne!(lines[1].id, lines[3].id);
        assert!(validate_source_document(
            response.source_hash.as_deref().unwrap(),
            lines
        ));
        let wire = serde_json::to_value(&response).unwrap();
        assert!(wire["lines"][0]["timeSeconds"].is_null());
        assert!(wire["plainLyrics"].as_str().is_some());
    }

    #[test]
    fn rejects_wrong_artist_title_or_duration() {
        let mutations: [fn(&mut ApiRecord); 3] = [
            |value: &mut ApiRecord| value.artist_name = "Another Artist".into(),
            |value: &mut ApiRecord| value.track_name = "Another Song".into(),
            |value: &mut ApiRecord| value.duration = 183.0,
        ];
        for mutate in mutations {
            let mut value = record();
            mutate(&mut value);
            assert_eq!(classify_record(&request(), value).status, "unmatched");
        }
    }

    #[test]
    fn reports_instrumental_unsynced_and_missing_lyrics_distinctly() {
        let mut value = record();
        value.instrumental = true;
        assert_eq!(classify_record(&request(), value).status, "instrumental");
        let mut value = record();
        value.synced_lyrics = None;
        assert_eq!(classify_record(&request(), value).status, "unsynced");
        let mut value = record();
        value.synced_lyrics = None;
        value.plain_lyrics = None;
        assert_eq!(classify_record(&request(), value).status, "notFound");
    }

    #[test]
    fn accepts_missing_album_and_a_single_provider_credit_for_a_collaboration() {
        let request = LyricsRequest {
            track_name: "Nunca vas a comprender".into(),
            artist_name: "Rita Payés & Elisabeth Roma".into(),
            album_name: Some("Como la piel".into()),
            duration_seconds: 244.631,
        };
        let record = ApiRecord {
            track_name: "Nunca vas a comprender".into(),
            artist_name: "Rita Payés".into(),
            album_name: Some("Como la piel".into()),
            duration: 245.0,
            instrumental: false,
            synced_lyrics: Some("[00:02.00] synthetic".into()),
            plain_lyrics: None,
        };
        let result = classify_record(&request, record);
        assert_eq!(result.status, "synced");
        assert_eq!(
            result.matched.as_ref().unwrap().album_name.as_deref(),
            Some("Como la piel")
        );
        let mut without_album = request;
        without_album.album_name = None;
        let album_missing_from_provider = ApiRecord {
            track_name: "Nunca vas a comprender".into(),
            artist_name: "Rita Payés".into(),
            album_name: None,
            duration: 245.0,
            instrumental: false,
            synced_lyrics: Some("[00:02.00] synthetic".into()),
            plain_lyrics: None,
        };
        assert_eq!(
            classify_record(&without_album, album_missing_from_provider).status,
            "synced"
        );
    }

    #[test]
    fn artist_credit_matching_does_not_accept_an_unrelated_artist() {
        assert!(artist_matches("Rita Payés & Elisabeth Roma", "Rita Payés"));
        assert!(!artist_matches(
            "Rita Payés feat. Elisabeth Roma",
            "Elisabeth Roma"
        ));
        assert!(!artist_matches(
            "Rita Payés & Elisabeth Roma",
            "Another Artist"
        ));
        assert!(!complete_artist_credit_matches(
            "Y; Artist One; Artist Two",
            "Artist One; Artist Two"
        ));
        assert!(!complete_artist_credit_matches(
            "Artist One & Artist Two",
            "Artist One, Y, Artist Two"
        ));
    }

    #[test]
    fn reported_recording_can_use_a_single_release_with_complete_collaboration_credits() {
        let request = LyricsRequest {
            track_name: "Nunca vas a comprender".into(),
            artist_name: "Rita Payés & Elisabeth Roma".into(),
            album_name: Some("Como la piel".into()),
            duration_seconds: 244.631,
        };
        for artist in [
            "Rita Payés; Elisabeth Roma",
            "Rita Payés and Elisabeth Roma",
            "Rita Payés y Elisabeth Roma",
        ] {
            let mut value = record();
            value.track_name = request.track_name.clone();
            value.artist_name = artist.into();
            value.album_name = Some("Nunca vas a comprender".into());
            value.duration = 245.0;
            assert_eq!(classify_record(&request, value.clone()).status, "synced");
            value.duration = 233.0;
            assert_eq!(classify_record(&request, value).status, "unmatched");
        }
        let mut incomplete = record();
        incomplete.track_name = request.track_name.clone();
        incomplete.artist_name = "Rita Payés".into();
        incomplete.album_name = Some("Different release".into());
        incomplete.duration = 245.0;
        assert_eq!(classify_record(&request, incomplete).status, "unmatched");
        assert!(!artist_matches(
            &request.artist_name,
            "Rita Payés & Another Singer"
        ));
    }

    #[test]
    fn timestamps_are_absolute_and_malformed_entries_are_ignored() {
        assert_eq!(
            parse_lrc("[02:03.4] valid\n[99:80.00] bad\n[01:02:03.5] hour"),
            vec![
                LyricsLine {
                    id: stable_line_id(Some(123.4), "valid", 0),
                    time_seconds: Some(123.4),
                    text: "valid".into()
                },
                LyricsLine {
                    id: stable_line_id(Some(3723.5), "hour", 0),
                    time_seconds: Some(3723.5),
                    text: "hour".into()
                },
            ]
        );
    }

    #[test]
    fn current_track_request_uses_only_loaded_track_metadata() {
        let snapshot = serde_json::json!({
            "status":"playing", "track":{"title":"Song","artist":"Artist","album":"Album","durationSeconds":201.5},
            "queue":[{"title":"different queued song"}], "candidate":{"url":"https://private.invalid"}
        });
        let request = request_from_snapshot(&snapshot).unwrap();
        assert_eq!(request.track_name, "Song");
        assert_eq!(request.artist_name, "Artist");
        assert_eq!(request.album_name.as_deref(), Some("Album"));
        assert_eq!(request.duration_seconds, 201.5);
        let excerpt = serde_json::json!({"status":"playing","track":{"title":"Chapter","artist":"Artist","album":"Album","durationSeconds":201.5,"playbackRange":{"startTime":20.0}}});
        assert!(request_from_snapshot(&excerpt).is_none());
        assert!(request_from_snapshot(&serde_json::json!({"status":"idle"})).is_none());
        let no_album = serde_json::json!({"status":"playing","track":{"title":"Song","artist":"Artist","durationSeconds":201.5}});
        assert_eq!(request_from_snapshot(&no_album).unwrap().album_name, None);
    }

    #[tokio::test]
    async fn local_sidecar_is_bound_to_registered_recording_and_unchanged_audio() {
        use crate::models::{LocalAsset, Track};
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let audio = dir.join("selected.flac");
        std::fs::write(&audio, b"synthetic audio identity fixture").unwrap();
        std::fs::write(audio.with_extension("lrc"), "[00:01] Synthetic lyric line").unwrap();
        let store = crate::test_support::open_store(&dir.join("test.sqlite")).unwrap();
        let req = request();
        let track = Track {
            id: "local:fixture".into(),
            provider: "local".into(),
            provider_id: "fixture".into(),
            source_url: audio.to_string_lossy().into_owned(),
            title: req.track_name.clone(),
            artist: req.artist_name.clone(),
            duration_seconds: Some(req.duration_seconds),
            ..Track::default()
        };
        let asset = LocalAsset {
            id: "asset-fixture".into(),
            recording_id: track.id.clone(),
            path: audio.to_str().unwrap().into(),
            hash: format!("{:x}", Sha256::digest(std::fs::read(&audio).unwrap())),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: track.duration_seconds,
            size_bytes: None,
            bitrate_origin: None,
            processing: "fixture".into(),
            track: track.clone(),
        };
        store.save_asset(&asset).unwrap();
        let result = local_lyrics(&store, &track.id, &asset.path, &req)
            .await
            .unwrap();
        assert_eq!(result.provider, "localLrc");
        assert_eq!(result.status, "synced");
        assert!(local_lyrics(&store, "another-recording", &asset.path, &req)
            .await
            .is_none());
        let mut wrong = req.clone();
        wrong.artist_name = "Other performer".into();
        assert!(local_lyrics(&store, &track.id, &asset.path, &wrong)
            .await
            .is_none());
        std::fs::write(&audio, b"changed outside app").unwrap();
        assert!(local_lyrics(&store, &track.id, &asset.path, &req)
            .await
            .is_none());
    }

    fn visible_input() -> LyricsRequestInput {
        LyricsRequestInput {
            provider: Some("catalog".into()),
            track_id: None,
            local_path: None,
            track_name: "Visible Song".into(),
            artist_name: "Visible Artist".into(),
            album_name: None,
            duration_seconds: 201.5,
            playback_range: None,
            radio: false,
            detection: None,
            detected_track_verified: false,
        }
    }

    #[test]
    fn uses_visible_webview_metadata_but_native_snapshot_is_authoritative() {
        let webview = serde_json::json!({"engine":"webview","status":"idle"});
        let visible = request_for_current_track(&webview, Some(visible_input())).unwrap();
        assert_eq!(visible.track_name, "Visible Song");
        assert_eq!(visible.album_name, None);

        let native = serde_json::json!({
            "engine":"native","status":"playing",
            "track":{"title":"Native Song","artist":"Native Artist","durationSeconds":199.0}
        });
        let request = request_for_current_track(&native, Some(visible_input())).unwrap();
        assert_eq!(request.track_name, "Native Song");
    }

    #[test]
    fn youtube_official_upload_title_recovers_missing_byline_for_lyrics_only() {
        let video_id = "3KDKLR7D5-4";
        let title = "Sui Generis - Cuando Ya Me Empiece a Quedar Solo (Official Audio)";
        let native = serde_json::json!({
            "engine":"native", "status":"playing",
            "track":{"id":format!("youtube:{video_id}"),"provider":"youtube","providerId":video_id,"title":title,"artist":"","durationSeconds":231.0}
        });
        let from_snapshot = request_from_snapshot(&native).unwrap();
        assert_eq!(
            from_snapshot.track_name,
            "Cuando Ya Me Empiece a Quedar Solo"
        );
        assert_eq!(from_snapshot.artist_name, "Sui Generis");

        let webview = serde_json::json!({"engine":"webview","status":"playing"});
        let visible = LyricsRequestInput {
            provider: Some("youtube".into()),
            track_id: Some(format!("youtube:{video_id}")),
            local_path: None,
            track_name: title.into(),
            artist_name: "Artist unknown".into(),
            album_name: None,
            duration_seconds: 231.0,
            playback_range: None,
            radio: false,
            detection: None,
            detected_track_verified: false,
        };
        let from_visible = request_for_current_track(&webview, Some(visible)).unwrap();
        assert_eq!(from_visible.track_name, from_snapshot.track_name);
        assert_eq!(from_visible.artist_name, from_snapshot.artist_name);
        assert_eq!(native["track"]["artist"], "");

        let mut known_byline = native.clone();
        known_byline["track"]["artist"] = serde_json::json!("Verified byline");
        let known_request = request_from_snapshot(&known_byline).unwrap();
        assert_eq!(known_request.track_name, title);
        assert_eq!(known_request.artist_name, "Verified byline");

        let mut arbitrary_set = native.clone();
        arbitrary_set["track"]["title"] = serde_json::json!("Sui Generis - London Concert Set");
        let set_request = request_from_snapshot(&arbitrary_set).unwrap();
        assert_eq!(set_request.track_name, "Sui Generis - London Concert Set");
        assert_eq!(set_request.artist_name, "");

        let mut other_provider = native.clone();
        other_provider["track"]["provider"] = serde_json::json!("catalog");
        let untouched = request_from_snapshot(&other_provider).unwrap();
        assert_eq!(untouched.track_name, title);
        assert_eq!(untouched.artist_name, "");
    }

    #[test]
    fn only_verified_detection_overrides_native_parent_or_chapter_identity() {
        let snapshot = serde_json::json!({"engine":"native","status":"playing","track":{"id":"set","title":"Long Set","artist":"DJ","durationSeconds":3600,"playbackRange":{"startTime":0,"endTime":3600}}});
        let mut visible = visible_input();
        visible.track_id = Some("set:detected:600".into());
        visible.track_name = "Detected Song".into();
        visible.artist_name = "Detected Artist".into();
        visible.duration_seconds = 0.0;
        visible.detection = Some(DetectedLyricsContext {
            track_id: "set".into(),
            generation: 9,
            seek_serial: 2,
            resource_key: "resource".into(),
            detected_at_seconds: 600.,
        });
        assert!(request_for_current_track(&snapshot, Some(visible.clone())).is_none());
        visible.detected_track_verified = true;
        let request = request_for_current_track(&snapshot, Some(visible)).unwrap();
        assert_eq!(request.track_name, "Detected Song");
        assert_eq!(request.artist_name, "Detected Artist");
        assert_eq!(request.duration_seconds, 0.0);
    }

    #[test]
    fn verified_detection_flag_cannot_be_set_by_the_ui_payload() {
        let value = serde_json::json!({
            "trackId":"set:detected:10","localPath":null,"trackName":"Detected Song",
            "artistName":"Detected Artist","albumName":null,"durationSeconds":0.0,
            "playbackRange":null,"radio":false,"detectedTrackVerified":true,
            "detection":{"trackId":"set","generation":9,"seekSerial":0,"resourceKey":"key","detectedAtSeconds":10.}
        });
        let input: LyricsRequestInput = serde_json::from_value(value).unwrap();
        assert!(!input.detected_track_verified);
        assert!(detected_request(Some(&input)).is_none());
    }

    #[test]
    fn detected_lyrics_position_uses_the_observation_clock_for_each_playback_engine() {
        let native = serde_json::json!({"engine":"native","position":12.0,"track":{"playbackRange":{"startTime":300.0,"endTime":500.0}}});
        let webview = serde_json::json!({"engine":"webview","position":12.0,"absolutePosition":312.0,"track":{"playbackRange":{"startTime":300.0,"endTime":500.0}}});
        let full_native =
            serde_json::json!({"engine":"native","position":42.0,"track":{"playbackRange":null}});
        assert_eq!(detection_playback_position(&native), Some(312.0));
        assert_eq!(detection_playback_position(&webview), Some(312.0));
        assert_eq!(detection_playback_position(&full_native), Some(42.0));
    }

    #[tokio::test]
    #[ignore = "Explicit public metadata-only radio lyric lookup; no radio audio sent"]
    async fn live_identified_radio_song_returns_plain_lyrics_without_duration() {
        let snapshot = serde_json::json!({"engine":"native","status":"playing","duration":90000,"track":{"id":"radio:lyrics-live-fixture","provider":"radio","title":"Station","artist":"Station"},"radioNowPlaying":{"title":"Paper Wings","artist":"Gillian Welch","metadata":{}}});
        let result = get_current_track_lyrics_from_snapshot(&snapshot, None).await;
        assert_eq!(result.status, "unsynced");
        assert!(result.lines.as_ref().unwrap().len() > 5);
        assert!(result
            .lines
            .unwrap()
            .iter()
            .all(|line| line.time_seconds.is_none()));
        assert_eq!(result.matched.unwrap().artist_name, "Gillian Welch");
        let old = crate::lyrics_discovery::context(&snapshot, None).unwrap().0;
        let mut next = snapshot.clone();
        next["duration"] = serde_json::json!(100000);
        assert_eq!(
            crate::lyrics_discovery::context(&next, None).unwrap().0,
            old
        );
        next["radioNowPlaying"]["title"] = serde_json::json!("The Way It Goes");
        assert_ne!(
            crate::lyrics_discovery::context(&next, None).unwrap().0,
            old
        );
    }

    #[test]
    fn synced_radio_lyrics_need_the_length_of_the_recognized_recording() {
        let mut snapshot = serde_json::json!({"radioLyrics":{"artist":"Performer","title":"Song","durationSeconds":null,"clock":null}});
        assert!(radio_recording_request(&snapshot).is_none());
        assert!(radio_recording_request(&serde_json::json!({})).is_none());
        snapshot["radioLyrics"]["durationSeconds"] = serde_json::json!(200.4);
        let request = radio_recording_request(&snapshot).unwrap();
        snapshot["radioLyrics"]["shazamId"] = serde_json::json!("1");
        let key = track_cache_key(&request, Some(&snapshot["radioLyrics"]));
        snapshot["radioLyrics"]["shazamId"] = serde_json::json!("2");
        assert_ne!(
            key,
            track_cache_key(&request, Some(&snapshot["radioLyrics"]))
        );
        let record = |duration: f64| -> ApiRecord {
            serde_json::from_value(serde_json::json!({"trackName":"Song","artistName":"Performer","duration":duration,"instrumental":false,"syncedLyrics":"[00:01]Line"})).unwrap()
        };
        assert_eq!(classify_record(&request, record(202.0)).status, "synced");
        assert_eq!(classify_record(&request, record(206.0)).status, "unmatched");
    }

    #[tokio::test]
    async fn public_radio_uses_the_search_endpoint_and_preserves_provider_failure() {
        use axum::{extract::Query, http::StatusCode, routing::get, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let search = {
            let calls = calls.clone();
            get(move |Query(params): Query<HashMap<String, String>>| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::Relaxed);
                    if params.len() == 2
                        && params.get("track_name").map(String::as_str) == Some("Fixture Song")
                        && params.get("artist_name").map(String::as_str) == Some("Fixture Artist")
                    {
                        StatusCode::TOO_MANY_REQUESTS
                    } else {
                        StatusCode::BAD_REQUEST
                    }
                }
            })
        };
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/search", search))
                .await
                .unwrap();
        });
        let input = serde_json::from_value(serde_json::json!({
            "trackName": "Fixture Song", "artistName": "Fixture Artist",
            "durationSeconds": 0., "radio": true
        }))
        .unwrap();
        let endpoints = (
            Url::parse(&format!("http://{address}/get")).unwrap(),
            Url::parse(&format!("http://{address}/search")).unwrap(),
        );
        retain_shazam_lyrics(&serde_json::json!({
            "title": "Fixture Song", "subtitle": "Fixture Artist", "key": "42",
            "sections": [{"type": "LYRICS", "text": ["Private fixture lyrics"]}]
        }));
        let result = TEST_ENDPOINTS
            .scope(endpoints, public_visible_lyrics(input))
            .await;
        server.abort();
        let private = shazam_cache()
            .lock()
            .unwrap()
            .remove(&shazam_pair("Fixture Song", "Fixture Artist"))
            .unwrap();
        assert_eq!(private.value.provider, "shazam");
        assert_eq!(result.status, "providerUnavailable");
        assert!(result.plain_lyrics.is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn identified_radio_uses_song_metadata_and_never_stream_time_or_song_timestamps() {
        let mut snapshot = serde_json::json!({"engine":"native","status":"playing","duration":99999,"track":{"id":"radio:station","provider":"radio","title":"Station name","artist":"Station","durationSeconds":null},"radioNowPlaying":{"title":"Synthetic radio song","artist":"Synthetic performer","metadata":{"album":"Synthetic album"}}});
        let request = radio_request(&snapshot, None).unwrap();
        assert_eq!(request.duration_seconds, 0.);
        assert_eq!(request.track_name, "Synthetic radio song");
        let record:ApiRecord=serde_json::from_value(serde_json::json!({"trackName":"Synthetic radio song","artistName":"Synthetic performer","duration":240,"instrumental":false,"syncedLyrics":"[00:01]Synthetic radio lyric"})).unwrap();
        assert!(radio_record_matches(&request, &record));
        let document = untimed_record(&request, record.clone());
        assert_eq!(document.status, "unsynced");
        assert!(document
            .lines
            .unwrap()
            .iter()
            .all(|line| line.time_seconds.is_none()));
        let mut wrong = record;
        wrong.artist_name = "Another performer".into();
        assert!(!radio_record_matches(&request, &wrong));
        snapshot["radioNowPlaying"] = Value::Null;
        snapshot["duration"] = serde_json::json!(200);
        assert!(radio_request(&snapshot, None).is_none());
        assert!(request_for_current_track(&snapshot, None).is_none());
        snapshot["track"]["provider"] = serde_json::json!("youtube");
        snapshot["radioNowPlaying"] = serde_json::json!({"title":"Bogus","artist":"Bogus"});
        assert!(radio_request(&snapshot, None).is_none());
    }

    #[test]
    fn imported_full_track_lyrics_use_current_decoder_duration_without_editing_metadata() {
        let mut snapshot = serde_json::json!({"engine":"native","status":"playing","trackId":"import:song","duration":241.92,"track":{"id":"import:song","title":"The Way It Goes","artist":"Gillian Welch","durationSeconds":null}});
        let request = request_for_current_track(&snapshot, None).unwrap();
        assert_eq!(request.duration_seconds, 241.92);
        assert!(valid_request(&request));
        assert!(snapshot["track"]["durationSeconds"].is_null());
        snapshot["track"]["durationSeconds"] = serde_json::json!(242.);
        assert_eq!(
            request_for_current_track(&snapshot, None)
                .unwrap()
                .duration_seconds,
            242.
        );
        snapshot["track"]["durationSeconds"] = Value::Null;
        snapshot["trackId"] = serde_json::json!("different-item");
        assert!(request_for_current_track(&snapshot, None).is_none());
        snapshot["trackId"] = serde_json::json!("import:song");
        snapshot["track"]["playbackRange"] = serde_json::json!({"startTime":10.,"endTime":30.});
        assert!(request_for_current_track(&snapshot, None).is_none());
        snapshot["track"]["playbackRange"] = Value::Null;
        snapshot["track"]["provenance"] =
            serde_json::json!({"approximateExcerpt":{"startSeconds":10,"endSeconds":30}});
        assert!(request_for_current_track(&snapshot, None).is_none());
    }

    #[test]
    fn visible_excerpt_or_active_native_excerpt_is_not_queried() {
        let mut visible = visible_input();
        visible.playback_range = Some(serde_json::json!({"startTime":10.0,"endTime":20.0}));
        assert!(request_for_current_track(
            &serde_json::json!({"engine":"webview","status":"idle"}),
            Some(visible)
        )
        .is_none());
        let native_chapter = serde_json::json!({
            "engine":"native","status":"playing",
            "track":{"title":"Chapter","artist":"Artist","durationSeconds":201.0,"playbackRange":{"startTime":20.0}}
        });
        assert!(request_for_current_track(&native_chapter, Some(visible_input())).is_none());
    }

    fn native_fixture() -> Vec<ApiRecord> {
        serde_json::from_str(include_str!(
            "../tests/fixtures/lyrics-native-title/cho-yong-pil-lrclib.json"
        ))
        .unwrap()
    }

    fn dragonfly(duration: f64) -> LyricsRequest {
        LyricsRequest {
            track_name: "Red Dragonfly".into(),
            artist_name: "Yong Pil Cho".into(),
            album_name: Some("30th Anniversary Greatest Hits, Pt. 2".into()),
            duration_seconds: duration,
        }
    }

    #[test]
    fn native_title_found_from_verified_native_artist_and_runtime() {
        let names = vec!["赵容弼".to_owned(), "조용필".to_owned()];
        let (variant, record) = native_title_match(&dragonfly(327.0), &names, &native_fixture())
            .expect("327 s song by the native artist");
        assert_eq!(variant.track_name, "고추잠자리");
        let result = classify_record(&variant, record);
        assert_eq!(result.status, "synced");
        assert_eq!(result.matched.unwrap().duration_seconds, 327.0);
    }

    #[test]
    fn timed_lyrics_of_another_length_do_not_replace_plain_ones() {
        let names = vec!["조용필".to_owned()];
        let mut plain = native_fixture()
            .into_iter()
            .find(|row| row.track_name == "고추잠자리" && row.duration == 327.0)
            .unwrap();
        plain.artist_name = "조용필".into();
        plain.synced_lyrics = None;
        plain.plain_lyrics = Some("가사".into());
        let timed = |duration: f64| ApiRecord {
            duration,
            synced_lyrics: Some("[00:01.00] 시간".into()),
            ..plain.clone()
        };
        let choose = |other: ApiRecord| {
            let rows = [plain.clone(), other];
            native_title_match(&dragonfly(327.0), &names, &rows)
                .unwrap()
                .1
        };
        for seconds in [380.0, 300.0, f64::NAN] {
            let chosen = choose(timed(seconds));
            assert_eq!(chosen.duration, 327.0);
            assert!(chosen.synced_lyrics.is_none());
        }
        assert!(choose(timed(328.0)).synced_lyrics.is_some());
    }

    #[test]
    fn native_title_is_refused_for_other_runtimes_artists_or_ambiguity() {
        let names = vec!["赵容弼".to_owned()];
        // Runtime off by more than 2 s, or an artist that is not a verified name.
        assert!(native_title_match(&dragonfly(300.0), &names, &native_fixture()).is_none());
        assert!(
            native_title_match(&dragonfly(327.0), &["趙容弼".to_owned()], &native_fixture())
                .is_none()
        );
        assert!(native_title_match(&dragonfly(327.0), &[], &native_fixture()).is_none());
        // Two different songs by the verified artist inside the window: ambiguous.
        let mut records = native_fixture();
        records[2].duration = 326.0;
        assert!(native_title_match(&dragonfly(327.0), &names, &records).is_none());
        // Similar-looking artist ("赵容弼 & Friends") never counts.
        let mut records = native_fixture();
        records.truncate(1);
        records[0].artist_name = "赵容弼 & Friends".into();
        assert!(native_title_match(&dragonfly(327.0), &names, &records).is_none());
    }

    fn entry(title: &str, artist: &str, duration: f64) -> ApiRecord {
        ApiRecord {
            track_name: title.into(),
            artist_name: artist.into(),
            album_name: None,
            duration,
            instrumental: false,
            synced_lyrics: Some("[00:01.00] line".into()),
            plain_lyrics: Some("line".into()),
        }
    }

    fn wanted(title: &str, artist: &str) -> LyricsRequest {
        LyricsRequest {
            track_name: title.into(),
            artist_name: artist.into(),
            album_name: None,
            duration_seconds: 200.0,
        }
    }

    #[test]
    fn two_script_requests_match_either_spelling_with_the_same_gates() {
        let request = wanted("고추잠자리 (Red Dragonfly)", "조용필 (CHO YONG PIL)");
        for (title, artist) in [
            ("고추잠자리", "조용필"),
            ("Red Dragonfly", "Cho Yong Pil"),
            ("고추잠자리", "Cho Yong Pil"),
        ] {
            assert!(record_matches(&request, &entry(title, artist, 201.5)));
        }
        // The other direction: the record carries both spellings.
        assert!(record_matches(
            &wanted("O Horos Tis Alikis", "Aliki Vougiouklaki"),
            &entry(
                "Ο Χορός Της Αλίκης (O Horos Tis Alikis)",
                "Aliki Vougiouklaki",
                200.0
            )
        ));
        for record in [
            entry("고추잠자리", "조용필", 202.5),
            entry("고추잠자리 (Live)", "조용필", 200.0),
            entry("허공", "조용필", 200.0),
            entry("고추잠자리", "조용팔", 200.0),
        ] {
            assert!(!record_matches(&request, &record), "{record:?}");
        }
        assert!(!record_matches(
            &wanted("조용필 - Red Dragonfly", "조용필"),
            &entry("조용필", "조용필", 200.0)
        ));
        assert!(!record_matches(
            &wanted("고추잠자리 (Live)", "조용필"),
            &entry("고추잠자리", "조용필", 200.0)
        ));
        // A longer gap gives text without timing only.
        let longer = entry("고추잠자리", "조용필", 206.0);
        assert!(!record_matches(&request, &longer));
        assert!(plain_text_record_matches(&request, &longer));
    }

    #[test]
    fn two_script_searches_are_bounded() {
        assert_eq!(search_queries(&wanted("허공", "조용필")).len(), 2);
        assert_eq!(
            search_queries(&wanted("고추잠자리 (Red Dragonfly)", "조용필")).len(),
            4
        );
        let both = search_queries(&wanted(
            "고추잠자리 (Red Dragonfly)",
            "조용필 (CHO YONG PIL)",
        ));
        assert_eq!(both.len(), 6);
        assert!(both.contains(&("Red Dragonfly".into(), Some("CHO YONG PIL".into()))));
    }

    #[test]
    fn native_artist_names_reach_every_script_and_refuse_latin_titles() {
        let names = [
            "Yong Pil Cho",
            "조용필",
            "Cho Yong Pil",
            "チョー・ヨンピル",
            "赵容弼",
            "趙容弼",
        ]
        .map(str::to_owned);
        assert_eq!(
            native_artist_names(&dragonfly(327.0), &names),
            ["조용필", "チョー・ヨンピル", "赵容弼", "趙容弼"]
        );
        assert_eq!(
            native_artist_names(&dragonfly(327.0), &["조용필 (CHO YONG PIL)".to_owned()]),
            ["조용필"]
        );
        // Another Latin title at this runtime is another song, not a native title.
        let mut records = native_fixture();
        records.truncate(1);
        records[0].track_name = "Short Hair".into();
        assert!(native_title_match(&dragonfly(327.0), &["赵容弼".to_owned()], &records).is_none());
    }

    /// Read-only LRCLIB check of public songs:
    /// `cargo test -p burrata-providers --lib -- --ignored --nocapture live_two_script`.
    #[tokio::test]
    #[ignore]
    async fn live_two_script_lyrics() {
        for (title, artist, duration) in [
            ("고추잠자리 (Red Dragonfly)", "조용필", 327.0),
            ("고추잠자리", "조용필 (CHO YONG PIL)", 327.0),
            ("고추잠자리 (Red Dragonfly)", "조용필 (CHO YONG PIL)", 327.0),
            ("고추잠자리 (Live)", "조용필 (CHO YONG PIL)", 327.0),
            (
                "Ο Χορός Της Αλίκης (O Horos Tis Alikis)",
                "Aliki Vougiouklaki",
                127.0,
            ),
            (
                "Ο Χορός Της Αλίκης (O Horos Tis Alikis)",
                "Αλίκη Βουγιουκλάκη (Aliki Vougiouklaki)",
                127.0,
            ),
            ("夜に駆ける (Yoru ni Kakeru)", "YOASOBI", 261.0),
            ("Группа крови (Gruppa Krovi)", "Кино (Kino)", 284.0),
            (
                "نسم علينا الهوى (Nassam Alayna El Hawa)",
                "فيروز (Fairuz)",
                243.0,
            ),
        ] {
            let request = LyricsRequest {
                track_name: title.into(),
                artist_name: artist.into(),
                album_name: None,
                duration_seconds: duration,
            };
            let result = public_lyrics(&request).await;
            println!(
                "LIVE {title} / {artist} / {duration}: {} {:?}",
                result.status,
                result
                    .matched
                    .map(|m| (m.track_name, m.artist_name, m.duration_seconds))
            );
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let dragonfly = LyricsRequest {
            track_name: "Red Dragonfly".into(),
            artist_name: "Yong Pil Cho".into(),
            album_name: None,
            duration_seconds: 327.0,
        };
        // The names a linked MusicBrainz artist lends (from its public profile).
        let names = ["조용필", "チョー・ヨンピル", "赵容弼", "趙容弼"].map(str::to_owned);
        let result = discover_native_title(&dragonfly, &names).await;
        println!(
            "LIVE Red Dragonfly / Yong Pil Cho via linked names: {:?}",
            result.map(|r| (
                r.status,
                r.matched
                    .map(|m| (m.track_name, m.artist_name, m.duration_seconds))
            ))
        );
    }

    #[test]
    fn native_title_search_accepts_only_a_spelling_of_a_native_request() {
        let names = ["赵容弼".to_owned()];
        let mut request = dragonfly(327.0);
        request.track_name = "고추잠자리 (Red Dragonfly)".into();
        assert!(native_title_match(&request, &names, &native_fixture()).is_some());
        request.track_name = "허공".into();
        assert!(native_title_match(&request, &names, &native_fixture()).is_none());
    }

    #[test]
    fn native_script_detection_ignores_latin_diacritics() {
        assert!(
            has_native_script("조용필")
                && has_native_script("Αλίκη")
                && has_native_script("Пугачёва")
        );
        assert!(!has_native_script("Beyoncé") && !has_native_script("Cho Yong Pil"));
    }
}
