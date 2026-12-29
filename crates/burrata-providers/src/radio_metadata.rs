//! Station descriptions, stream metadata, and automatic fallback song recognition.
use super::{
    get_radio_metadata, get_radio_stations_saved, RadioMetadata, RadioStation, RadioTrackMetadata,
};
use crate::{
    recognition_pause::{read_answer, service, Service},
    storage::Store,
    tools,
};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::IpAddr;
use std::{
    collections::HashMap,
    env, fs,
    future::Future,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;
#[cfg(test)]
use tokio::sync::Mutex;

const HISTORY_KEY: &str = "radioHistory.v1";
const HISTORY_STATION_LIMIT: usize = 200;
const HISTORY_ITEM_LIMIT: usize = 50;
const MAX_HOME_PAGE_BYTES: usize = 256 * 1024;
const MAX_ICY_BYTES: usize = 1024 * 1024;
const SONGREC_CAPTURE_SECONDS: u8 = 12;
const RECOGNITION_COOLDOWN: Duration = Duration::from_secs(90);
/// The engine plans its looks at a playing station at least 8 s apart; this only guards that.
const PLANNED_SPACING: Duration = Duration::from_millis(7500);
const RECOGNITION_CACHE_LIMIT: usize = 128;
const MAX_SHAZAM_OFFSET_SECONDS: f64 = 24.0 * 60.0 * 60.0;
const MAX_SHAZAM_SYNC_SKEW: f64 = 0.001;
static RECOGNITION_STATE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, RecognitionState>>> =
    std::sync::OnceLock::new();

#[derive(Default)]
struct PlayedRadioEvidence {
    last_station_pair: Option<(String, String)>,
    rejected_station_pair: Option<(String, String)>,
    audio: Option<(RadioTrackMetadata, Instant)>,
    /// The audible song is expected to last until then.
    lasts_until: Option<Instant>,
}
impl PlayedRadioEvidence {
    fn audible(&self) -> Option<&RadioTrackMetadata> {
        self.audio
            .as_ref()
            .filter(|(_, at)| {
                at.elapsed() <= Duration::from_secs(45)
                    || self.lasts_until.is_some_and(|until| Instant::now() < until)
            })
            .map(|(track, _)| track)
    }
}
static PLAYED_RADIO_EVIDENCE: std::sync::OnceLock<
    std::sync::Mutex<HashMap<(String, u64), PlayedRadioEvidence>>,
> = std::sync::OnceLock::new();

/// Parsed SongRec identity plus the optional reference-time offset from its
/// first Shazam match. The offset/skew are untrusted provider data. Shazam
/// associates the top-level track with the first match within the same
/// response; match and track IDs are opaque and aren't assumed interchangeable.
#[derive(Debug, Clone, PartialEq)]
pub struct SongRecRecognition {
    pub metadata: RadioTrackMetadata,
    /// Where in the reference recording the sample starts, whatever the skew: a station may play a
    /// song a little faster, and its real speed comes from two of these.
    pub reference_offset_seconds: Option<f64>,
    pub match_offset_seconds: Option<f64>,
    pub match_time_skew: Option<f64>,
}
fn played_radio_evidence() -> &'static std::sync::Mutex<HashMap<(String, u64), PlayedRadioEvidence>>
{
    PLAYED_RADIO_EVIDENCE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}
fn metadata_pair(track: &RadioTrackMetadata) -> (String, String) {
    (
        track.artist.trim().to_lowercase(),
        track.title.trim().to_lowercase(),
    )
}
/// Only callers that verified the capture's active playback generation publish
/// audible fingerprint evidence. It never crosses a station/source generation.
pub fn record_played_radio_identification(
    station_id: &str,
    generation: u64,
    identified: Option<&RadioTrackMetadata>,
) {
    let Some(identified) = identified.filter(|track| valid_history_track(track)) else {
        return;
    };
    let mut states = played_radio_evidence()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = states.entry((station_id.into(), generation)).or_default();
    if let Some(pair) = &state.last_station_pair {
        if airing_names((&pair.0, &pair.1), (&identified.artist, &identified.title)) {
            state.rejected_station_pair = None;
        } else {
            state.rejected_station_pair = Some(pair.clone());
        }
    }
    state.audio = Some((identified.clone(), Instant::now()));
    state.lasts_until = None;
}
/// The title without its mix, edit, live or version qualifier: "(Kascade mix)", "[Live]" or " - Radio Edit".
fn base_title(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.split(" - ").next().unwrap_or_default();
    burrata_core::matching::normalize(out)
}
fn has_qualifier(title: &str) -> bool {
    base_title(title) != burrata_core::matching::normalize(title)
}
fn same_artist(a: &str, b: &str) -> bool {
    burrata_core::matching::normalize(a) == burrata_core::matching::normalize(b)
}
/// Same performer and same base title, whatever the qualifier says.
fn same_song(a: &RadioTrackMetadata, b: &RadioTrackMetadata) -> bool {
    same_artist(&a.artist, &b.artist) && base_title(&a.title) == base_title(&b.title)
}
/// Display continuity only. Keep explicit mixes, edits and performances in the key.
pub fn same_radio_airing(a: &RadioTrackMetadata, b: &RadioTrackMetadata) -> bool {
    !conflicting_ids(a, b) && airing_names((&a.artist, &a.title), (&b.artist, &b.title))
}

fn conflicting_ids(a: &RadioTrackMetadata, b: &RadioTrackMetadata) -> bool {
    let Some((x, y)) = a.identifiers.as_ref().zip(b.identifiers.as_ref()) else {
        return false;
    };
    let different = |a: &Option<String>, b: &Option<String>| {
        a.as_ref().zip(b.as_ref()).is_some_and(|(l, r)| l != r)
    };
    different(&x.isrc, &y.isrc) || different(&x.shazam_id, &y.shazam_id)
}

fn airing_names(a: (&str, &str), b: (&str, &str)) -> bool {
    use std::sync::LazyLock;
    static CREDIT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(?:(?:feat(?:uring)?|ft)\.?\s+|w/\s*)([^()\[\]–—-]+)").unwrap()
    });
    static VERSION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(?:lp|album|single|original)\s+version\b").unwrap()
    });
    let key = |s: &str| {
        burrata_core::matching::normalize_title_ignoring_intraword_apostrophes(
            &CREDIT.replace_all(s, ""),
        )
    };
    // Join dotted initials only in artist credits. Keep ordinary word breaks in both fields.
    static INITIALS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\b(?:\p{L}\.\s*)+\p{L}\b").unwrap());
    let joined_key = |s: &str| {
        key(&INITIALS.replace_all(s, |m: &regex::Captures<'_>| {
            m[0].replace(|c: char| c == '.' || c.is_whitespace(), "")
        }))
    };
    // Dots can also stand for spaces, as in "B. B. King" and "B B King".
    let artists_match = |x: &str, y: &str| key(x) == key(y) || joined_key(x) == joined_key(y);
    let title = |s: &str| key(&VERSION.replace_all(s, ""));
    if title(a.1) != title(b.1) {
        return false;
    }
    if artists_match(a.0, b.0) {
        return true;
    }
    // A guest in the title may be listed as a second performer instead.
    let moved = |(artist, title): (&str, &str), artists: &str| {
        artists.rsplit_once(" & ").is_some_and(|(lead, guest)| {
            artists_match(lead, artist)
                && [artist, title].iter().any(|field| {
                    CREDIT
                        .captures_iter(field)
                        .any(|credit| artists_match(&credit[1], guest))
                })
        })
    };
    moved(a, b.0) || moved(b, a.0)
}

fn enriched(mut known: RadioTrackMetadata, extra: &RadioTrackMetadata) -> RadioTrackMetadata {
    known.artwork_url = known.artwork_url.or_else(|| extra.artwork_url.clone());
    known.album = known.album.or_else(|| extra.album.clone());
    known.year = known.year.or_else(|| extra.year.clone());
    if let Some(ids) = &extra.identifiers {
        let saved = known.identifiers.get_or_insert_with(Default::default);
        saved.isrc = saved.isrc.take().or_else(|| ids.isrc.clone());
        saved.shazam_id = saved.shazam_id.take().or_else(|| ids.shazam_id.clone());
        saved.apple_music_url = saved
            .apple_music_url
            .take()
            .or_else(|| ids.apple_music_url.clone());
    }
    known
}

/// What a fingerprint result may change about a song already established for this station tag. A result
/// for the same song that drops the mix/version qualifier is a downgrade and the established identity
/// stays; a result that keeps the qualifier may use the fingerprint's spelling ("Kaskade Remix"); a
/// different song replaces it.
pub fn settle_identification(
    established: Option<&RadioTrackMetadata>,
    identified: RadioTrackMetadata,
) -> RadioTrackMetadata {
    match established {
        Some(known) if same_song(known, &identified) && !conflicting_ids(known, &identified) => {
            if has_qualifier(&known.title) && !has_qualifier(&identified.title) {
                let mut qualified = known.clone();
                qualified.identifiers = identified.identifiers;
                qualified
            } else {
                identified
            }
        }
        _ => identified,
    }
}
/// Record a fingerprint result for the audible song and return the identity to show: the station tag
/// (or, without one, the earlier recognition) is the established identity within one song.
pub fn adopt_identification(
    station_id: &str,
    generation: u64,
    station_reported: Option<&RadioTrackMetadata>,
    identified: Option<RadioTrackMetadata>,
) -> Option<RadioTrackMetadata> {
    let identified = identified.filter(valid_history_track)?;
    let earlier = played_radio_evidence()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(station_id.to_owned(), generation))
        .and_then(|state| state.audio.as_ref())
        .filter(|(_, at)| at.elapsed() <= Duration::from_secs(45 * 60))
        .map(|(track, _)| track.clone());
    let settled = match station_reported.or(earlier.as_ref()) {
        Some(tag) if same_radio_airing(tag, &identified) => enriched(tag.clone(), &identified),
        known => settle_identification(known, identified),
    };
    record_played_radio_identification(station_id, generation, Some(&settled));
    Some(settled)
}
/// A repeated, contradicted station tag cannot overwrite a newer audible match.
/// A changed station tag is considered fresh again; expired audio is not shown
/// indefinitely and instead allows another bounded fingerprint cycle.
pub fn reconcile_played_radio_metadata(
    station_id: &str,
    generation: u64,
    reported: Option<RadioTrackMetadata>,
) -> Option<RadioTrackMetadata> {
    let mut states = played_radio_evidence()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if states.len() >= 128 && !states.contains_key(&(station_id.into(), generation)) {
        states.clear();
    }
    let state = states.entry((station_id.into(), generation)).or_default();
    if let Some(reported) = &reported {
        let pair = metadata_pair(reported);
        // Recognition can win the race against the first station poll. Treat
        // that first conflicting tag like a previously observed stale tag.
        if state.last_station_pair.is_none()
            && state.audio.as_ref().is_some_and(|(audio, at)| {
                at.elapsed() <= Duration::from_secs(45) && !same_radio_airing(audio, reported)
            })
        {
            state.rejected_station_pair = Some(pair.clone());
        }
        if state
            .rejected_station_pair
            .as_ref()
            .is_some_and(|old| !airing_names((&old.0, &old.1), (&pair.0, &pair.1)))
        {
            state.rejected_station_pair = None;
        }
        state.last_station_pair = Some(pair);
        if state.rejected_station_pair.is_none() {
            if let Some((audio, _)) = &mut state.audio {
                if same_radio_airing(audio, reported) {
                    *audio = enriched(audio.clone(), reported);
                    return Some(audio.clone());
                }
            }
            // A missing poll after a change must not resurrect the previous cover or name.
            state.audio = None;
            state.lasts_until = None;
            return Some(reported.clone());
        }
    }
    state.audible().cloned()
}

/// Keep showing the last audible match until the next planned look at the stream.
pub fn hold_played_radio_evidence(station_id: &str, generation: u64, lasts: Duration) {
    if let Some(state) = played_radio_evidence()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&(station_id.to_owned(), generation))
    {
        state.lasts_until = Some(Instant::now() + lasts);
    }
}

/// A missing qualifier is common in fingerprints. Two explicit versions must agree.
pub fn same_radio_recording(a: (&str, &str), b: (&str, &str)) -> bool {
    same_artist(a.0, b.0)
        && base_title(a.1) == base_title(b.1)
        && (!has_qualifier(a.1)
            || !has_qualifier(b.1)
            || burrata_core::matching::normalize(a.1) == burrata_core::matching::normalize(b.1))
}

#[derive(Clone)]
struct RecognitionState {
    attempted_at: Instant,
    /// Burrata's own look at the playing stream: it never makes a person wait.
    live: bool,
    in_flight: bool,
    cached: Option<(RadioTrackMetadata, Instant)>,
}

enum RecognitionPolicy {
    Cached(RadioTrackMetadata),
    Skip(&'static str),
    Capture,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecognitionMode {
    Automatic,
    Manual,
    /// One planned look at the playing stream; the caller keeps the times.
    LivePlanned,
}

fn recognition_policy_for(
    state: Option<&RecognitionState>,
    now: Instant,
    mode: RecognitionMode,
) -> RecognitionPolicy {
    let Some(state) = state else {
        return RecognitionPolicy::Capture;
    };
    match mode {
        RecognitionMode::LivePlanned => {
            if state.in_flight {
                return RecognitionPolicy::Skip(
                    "Song recognition is already running for this station.",
                );
            }
            if now.saturating_duration_since(state.attempted_at) < PLANNED_SPACING {
                return RecognitionPolicy::Skip("Song recognition will retry after its cooldown.");
            }
        }
        RecognitionMode::Automatic => {
            if let Some((track, expires_at)) = &state.cached {
                if *expires_at > now {
                    return RecognitionPolicy::Cached(track.clone());
                }
            }
            if state.in_flight {
                return RecognitionPolicy::Skip(
                    "Automatic song recognition is already running for this station.",
                );
            }
            if now.saturating_duration_since(state.attempted_at) < RECOGNITION_COOLDOWN {
                return RecognitionPolicy::Skip(
                    "Song recognition was tried recently; Burrata will retry shortly if stream metadata remains unavailable.",
                );
            }
        }
        RecognitionMode::Manual => {
            if state.in_flight {
                return RecognitionPolicy::Skip(
                    "Song identification is already running for this station.",
                );
            }
            if !state.live
                && now.saturating_duration_since(state.attempted_at) < RECOGNITION_COOLDOWN
            {
                return RecognitionPolicy::Skip(
                    "Song identification was tried recently; wait for its cooldown before retrying.",
                );
            }
        }
    }
    RecognitionPolicy::Capture
}

fn recognition_states() -> &'static std::sync::Mutex<HashMap<String, RecognitionState>> {
    RECOGNITION_STATE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

struct RecognitionFlightGuard {
    station_id: String,
    attempted_at: Instant,
    completed: bool,
}

impl Drop for RecognitionFlightGuard {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        if let Some(state) = recognition_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(&self.station_id)
        {
            if state.attempted_at == self.attempted_at {
                state.in_flight = false;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct RadioHistoryState {
    stations: std::collections::BTreeMap<String, Vec<RadioTrackMetadata>>,
}

impl Default for RadioHistoryState {
    fn default() -> Self {
        Self {
            stations: std::collections::BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RadioStationDetails {
    pub station_id: String,
    pub name: String,
    pub stream_url: String,
    pub source_url: String,
    pub homepage_url: Option<String>,
    pub description: Option<String>,
    pub now_playing: Option<RadioTrackMetadata>,
    pub history: Vec<RadioTrackMetadata>,
    pub history_available: bool,
    pub note: String,
}

/// Fetch descriptive station information without updating history. Opening a
/// station's details must not imply that it is playing or create listening history.
pub async fn get_station_details(
    station_id: String,
    store: &Store,
) -> Result<RadioStationDetails, String> {
    let station = find_station(&station_id, store)?;
    let history = read_history(store, &station_id)?;
    describe_station(station_id, station, history).await
}

/// What a guest may be told about a station: the built-in public stations only, so a station the
/// host saved answers like any unknown one, and no listening history.
pub async fn get_public_station_details(station_id: String) -> Result<RadioStationDetails, String> {
    let station = super::get_radio_stations()
        .into_iter()
        .find(|station| station.id == station_id)
        .ok_or_else(|| "Radio station was not found".to_string())?;
    describe_station(station_id, station, Vec::new()).await
}

async fn describe_station(
    station_id: String,
    station: RadioStation,
    history: Vec<RadioTrackMetadata>,
) -> Result<RadioStationDetails, String> {
    let homepage_url = station
        .homepage_url
        .as_deref()
        .and_then(super::safe_http_url);
    let fetched_description = match homepage_url.as_deref() {
        Some(url) => fetch_station_description(url).await.ok().flatten(),
        None => None,
    };
    let description = fetched_description.or_else(|| curated_description(&station));
    let metadata = read_current_metadata(&station).await;
    let note = if metadata.now_playing.is_some() {
        "Current metadata is supplied by the station stream or service; it is not a verified catalog match.".into()
    } else {
        "No current track metadata is available. Automatic song recognition runs while this station is playing.".into()
    };
    Ok(RadioStationDetails {
        station_id,
        name: station.name,
        stream_url: station.stream_url,
        source_url: station.source_url,
        homepage_url,
        description,
        now_playing: metadata.now_playing,
        history_available: !history.is_empty(),
        history,
        note,
    })
}

fn curated_description(station: &RadioStation) -> Option<String> {
    match station.id.as_str() {
        "main" => Some(
            "Radio Paradise's Main Mix: eclectic rock, world music, electronica and more.".into(),
        ),
        "mellow" => Some("Radio Paradise's Mellow Mix.".into()),
        "rock" => Some("Radio Paradise's Rock Mix.".into()),
        "global" => Some("Radio Paradise's Global Mix.".into()),
        "the-north" => Some("Community public radio serving Duluth–Superior.".into()),
        _ => None,
    }
}

/// Poll metadata only for a stream that the app considers actively playing.
/// When `recognize` is true, a 12-second stream excerpt is processed through
/// configured ffmpeg and an already-installed SongRec CLI. No microphone is used.
pub async fn poll_radio_station(
    station_id: String,
    recognize: bool,
    store: &Store,
) -> Result<RadioMetadata, String> {
    let station = find_station(&station_id, store)?;
    let mut metadata = read_current_metadata(&station).await;
    if metadata.now_playing.is_none() && recognize {
        match recognize_station_track(&station, store).await {
            Ok((track, note)) => {
                metadata.now_playing = track;
                if let Some(note) = note {
                    metadata.note = note;
                }
            }
            Err(error) => {
                // Recognition is an optional enhancement; preserve stream polling and
                // history even when local capture or SongRec is unavailable.
                metadata.note = format!("{} Song recognition unavailable: {error}", metadata.note);
            }
        }
    }
    if let Some(mut track) = metadata.now_playing.take() {
        if valid_history_track(&track) {
            if track.observed_at.is_none() {
                track.observed_at = Some(chrono::Utc::now().to_rfc3339());
            }
            append_history(store, &station_id, &track)?;
        }
        metadata.now_playing = Some(track);
    }
    metadata.history = read_history(store, &station_id)?;
    metadata.history_available = !metadata.history.is_empty();
    if metadata.history_available {
        metadata.note = "Showing tracks observed while this station was playing in Burrata. Station metadata and SongRec results are not catalog-verified.".into();
    }
    Ok(metadata)
}

/// Force a fresh SongRec sample of the selected station's stream. This path is
/// user initiated and does not depend on the automatic-recognition setting or
/// the station's current ICY/provider metadata. Per-station cooldown and the
/// global SongRec gate still prevent duplicate captures.
pub async fn identify_radio_station(
    station_id: String,
    store: &Store,
) -> Result<RadioMetadata, String> {
    let station = find_station(&station_id, store)?;
    let (now_playing, note) =
        recognize_station_track_with(&station, RecognitionMode::Manual, || {
            recognize_station_track_uncached(&station, store, false)
        })
        .await?;
    let note = note.unwrap_or_else(|| {
        if now_playing.is_some() {
            "SongRec sampled the current station stream; catalog identity is unverified.".into()
        } else {
            "SongRec did not identify a track in this station stream excerpt.".into()
        }
    });
    let history = read_history(store, &station_id)?;
    Ok(RadioMetadata {
        station_read_failed: false,
        station_id,
        now_playing,
        seconds_remaining: None,
        history_available: !history.is_empty(),
        history,
        note,
    })
}

fn find_station(station_id: &str, store: &Store) -> Result<RadioStation, String> {
    if station_id.is_empty() || station_id.len() > 120 {
        return Err("Radio station ID is invalid".into());
    }
    get_radio_stations_saved(store)?
        .into_iter()
        .find(|station| station.id == station_id)
        .ok_or_else(|| "Radio station was not found".to_string())
}

async fn read_current_metadata(station: &RadioStation) -> RadioMetadata {
    if matches!(station.id.as_str(), "main" | "mellow" | "rock" | "global") {
        return get_radio_metadata(station.id.clone())
            .await
            .unwrap_or_else(|error| empty_metadata(&station.id, error, true));
    }
    RadioMetadata::from_icy_read(&station.id, fetch_icy_track(station).await)
}

impl RadioMetadata {
    pub fn from_icy_read(
        station_id: &str,
        read: Result<Option<RadioTrackMetadata>, String>,
    ) -> Self {
        match read {
        Ok(Some(track)) => RadioMetadata {
            station_read_failed:false,
            station_id: station_id.to_owned(),
            now_playing: Some(track),
            seconds_remaining: None,
            history: Vec::new(),
            history_available: false,
            note: "Current track was read from the stream's ICY metadata; catalog identity is unverified.".into(),
        },
        Ok(None) => empty_metadata(
            station_id,
            "This stream did not provide a readable current-track ICY tag.".into(),false,
        ),
        Err(error) => empty_metadata(station_id, error,true),
    }
    }
}

fn empty_metadata(station_id: &str, note: String, station_read_failed: bool) -> RadioMetadata {
    RadioMetadata {
        station_read_failed,
        station_id: station_id.to_owned(),
        now_playing: None,
        seconds_remaining: None,
        history: Vec::new(),
        history_available: false,
        note,
    }
}

async fn fetch_station_description(url: &str) -> Result<Option<String>, String> {
    let parsed = super::validate_stream_url(url)?;
    if parsed.scheme() != "https" || !public_host(parsed.host_str().unwrap_or_default()) {
        return Err("Station homepage must be a public HTTPS site".into());
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(7))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!(
            "Burrata/{} (station details)",
            crate::tools::app_version()
        ))
        .build()
        .map_err(|error| format!("Could not prepare station details request: {error}"))?;
    let response = client
        .get(parsed)
        .send()
        .await
        .map_err(|error| format!("Could not load station details: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Station details response failed: {error}"))?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_HOME_PAGE_BYTES as u64)
    {
        return Err("Station homepage is too large".into());
    }
    let mut response = response;
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Could not read station homepage: {error}"))?
    {
        if body.len().saturating_add(chunk.len()) > MAX_HOME_PAGE_BYTES {
            return Err("Station homepage is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    let html = String::from_utf8_lossy(&body);
    Ok(parse_station_description(&html))
}

fn public_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".local") {
        return false;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_broadcast()
                && !ip.is_multicast()
        }
        Ok(IpAddr::V6(ip)) => {
            !ip.is_loopback()
                && !ip.is_unique_local()
                && !ip.is_unicast_link_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
        }
        Err(_) => !host.is_empty(),
    }
}

fn parse_station_description(html: &str) -> Option<String> {
    let document = Html::parse_document(html);
    for selector in [
        "meta[name=description]",
        "meta[property='og:description']",
        "meta[name='twitter:description']",
    ] {
        let selector = Selector::parse(selector).ok()?;
        if let Some(value) = document
            .select(&selector)
            .find_map(|meta| meta.value().attr("content"))
            .and_then(clean_description)
        {
            return Some(value);
        }
    }
    None
}

fn clean_description(value: &str) -> Option<String> {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let normalized = normalized.trim();
    (!normalized.is_empty() && normalized.chars().count() <= 500).then(|| normalized.to_owned())
}

async fn fetch_icy_track(station: &RadioStation) -> Result<Option<RadioTrackMetadata>, String> {
    let url = super::validate_stream_url(&station.stream_url)?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!(
            "Burrata/{} (ICY metadata)",
            crate::tools::app_version()
        ))
        .build()
        .map_err(|error| format!("Could not prepare stream metadata request: {error}"))?;
    let response = client
        .get(url)
        .header("Icy-MetaData", "1")
        .send()
        .await
        .map_err(|error| format!("Could not read station stream metadata: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Station stream metadata response failed: {error}"))?;
    let interval = response
        .headers()
        .get("icy-metaint")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| (1..=MAX_ICY_BYTES).contains(value));
    let Some(interval) = interval else {
        return Ok(None);
    };
    let mut response = response;
    let target = interval.saturating_add(1 + 4080);
    let mut body = Vec::with_capacity(target.min(MAX_ICY_BYTES + 4081));
    while body.len() < target {
        let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("Could not read ICY metadata: {error}"))?
        else {
            break;
        };
        let take = (target - body.len()).min(chunk.len());
        body.extend_from_slice(&chunk[..take]);
        if body.len() > interval {
            let block_length = usize::from(body[interval]) * 16;
            if body.len() >= interval + 1 + block_length {
                break;
            }
        }
    }
    if body.len() <= interval {
        return Err("Stream ended before ICY metadata".into());
    }
    let block_length = usize::from(body[interval]) * 16;
    if interval + 1 + block_length > body.len() {
        return Err("Truncated ICY metadata".into());
    }
    if block_length == 0 {
        return Ok(None);
    }
    let block = String::from_utf8_lossy(&body[interval + 1..interval + 1 + block_length]);
    let Some(title) = parse_icy_stream_title(&block) else {
        return Ok(None);
    };
    let metadata = icy_track_metadata(station, &title);
    if is_station_branding_title(station, &metadata) {
        return Ok(None);
    }
    Ok(Some(metadata))
}

fn is_station_branding_title(station: &RadioStation, metadata: &RadioTrackMetadata) -> bool {
    let normalize = |value: &str| {
        value
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let station_name = normalize(&station.name);
    let title = normalize(&metadata.title);
    let artist = normalize(&metadata.artist);
    station_name.chars().count() >= 4
        && (artist == station_name || (artist.is_empty() && title.contains(&station_name)))
}

fn parse_icy_stream_title(block: &str) -> Option<String> {
    let marker = "StreamTitle=";
    let start = block.find(marker)? + marker.len();
    let rest = block[start..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let value = rest[quote.len_utf8()..].split(quote).next()?;
    let value = value.trim();
    (!value.is_empty() && value.chars().count() <= 300 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn icy_track_metadata(station: &RadioStation, stream_title: &str) -> RadioTrackMetadata {
    let (artist, title) = stream_title
        .split_once(" - ")
        .map(|(artist, title)| (artist.trim().to_owned(), title.trim().to_owned()))
        .filter(|(artist, title)| !artist.is_empty() && !title.is_empty())
        .unwrap_or_else(|| (String::new(), stream_title.trim().to_owned()));
    RadioTrackMetadata {
        identifiers: None,
        station_id: station.id.clone(),
        artist,
        title,
        album: None,
        year: None,
        artwork_url: None,
        source_url: station.source_url.clone(),
        observed_at: Some(chrono::Utc::now().to_rfc3339()),
        metadata_confidence: "station-reported ICY stream metadata; catalog identity unverified"
            .into(),
    }
}

fn valid_history_track(track: &RadioTrackMetadata) -> bool {
    !track.title.trim().is_empty()
        && track.title.chars().count() <= 300
        && !track.title.chars().any(char::is_control)
        && track.artist.chars().count() <= 300
        && !track.artist.chars().any(char::is_control)
}

fn read_history(store: &Store, station_id: &str) -> Result<Vec<RadioTrackMetadata>, String> {
    let Some(value) = store.get_json_preference(HISTORY_KEY)? else {
        return Ok(Vec::new());
    };
    let state: RadioHistoryState = serde_json::from_value(value)
        .map_err(|error| format!("Saved radio history could not be read: {error}"))?;
    Ok(state
        .stations
        .get(station_id)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .take(HISTORY_ITEM_LIMIT)
        .collect())
}

fn append_history(
    store: &Store,
    station_id: &str,
    track: &RadioTrackMetadata,
) -> Result<(), String> {
    let mut state = match store.get_json_preference(HISTORY_KEY)? {
        Some(value) => serde_json::from_value::<RadioHistoryState>(value)
            .unwrap_or_else(|_| RadioHistoryState::default()),
        None => RadioHistoryState::default(),
    };
    let history = state.stations.entry(station_id.to_owned()).or_default();
    if history
        .first()
        .is_some_and(|previous| same_track(previous, track))
    {
        return Ok(());
    }
    let mut observed = track.clone();
    if observed.observed_at.is_none() {
        observed.observed_at = Some(chrono::Utc::now().to_rfc3339());
    }
    history.insert(0, observed);
    history.truncate(HISTORY_ITEM_LIMIT);
    while state.stations.len() > HISTORY_STATION_LIMIT {
        if let Some(oldest_key) = state.stations.keys().next().cloned() {
            state.stations.remove(&oldest_key);
        }
    }
    let value = serde_json::to_value(state).map_err(|error| error.to_string())?;
    store.set_json_preference(HISTORY_KEY, &value)
}

fn same_track(a: &RadioTrackMetadata, b: &RadioTrackMetadata) -> bool {
    a.station_id == b.station_id
        && a.artist.trim().eq_ignore_ascii_case(b.artist.trim())
        && a.title.trim().eq_ignore_ascii_case(b.title.trim())
}

async fn recognize_station_track(
    station: &RadioStation,
    store: &Store,
) -> Result<(Option<RadioTrackMetadata>, Option<String>), String> {
    recognize_station_track_with(station, RecognitionMode::Automatic, || {
        recognize_station_track_uncached(station, store, true)
    })
    .await
}

async fn recognize_station_track_with<F, Fut>(
    station: &RadioStation,
    mode: RecognitionMode,
    recognize: F,
) -> Result<(Option<RadioTrackMetadata>, Option<String>), String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Option<RadioTrackMetadata>, String>>,
{
    let now = Instant::now();
    {
        let mut states = recognition_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match recognition_policy_for(states.get(&station.id), now, mode) {
            RecognitionPolicy::Cached(track) => {
                return Ok((Some(track), Some("Showing a recent SongRec match; it will be refreshed after the cache expires.".into())));
            }
            RecognitionPolicy::Skip(note) => return Ok((None, Some(note.into()))),
            RecognitionPolicy::Capture => {}
        }
        if states.len() >= RECOGNITION_CACHE_LIMIT && !states.contains_key(&station.id) {
            if let Some(oldest) = states
                .iter()
                .min_by_key(|(_, state)| state.attempted_at)
                .map(|(id, _)| id.clone())
            {
                states.remove(&oldest);
            }
        }
        states.insert(
            station.id.clone(),
            RecognitionState {
                attempted_at: now,
                live: mode == RecognitionMode::LivePlanned,
                in_flight: true,
                cached: None,
            },
        );
    }

    let mut flight_guard = RecognitionFlightGuard {
        station_id: station.id.clone(),
        attempted_at: now,
        completed: false,
    };
    let result = recognize().await;
    let mut states = recognition_states()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(state) = states.get_mut(&station.id) {
        state.in_flight = false;
        if let Ok(Some(track)) = &result {
            state.cached = Some((track.clone(), Instant::now() + RECOGNITION_COOLDOWN));
        }
    }
    flight_guard.completed = true;
    match result {
        Ok(track) => Ok((track, None)),
        Err(error) => Err(error),
    }
}

async fn recognize_station_track_uncached(
    station: &RadioStation,
    store: &Store,
    automatic: bool,
) -> Result<Option<RadioTrackMetadata>, String> {
    let Some(songrec) = find_executable(&["songrec", "SongRec"]) else {
        return Err("SongRec is not installed. Burrata will not install recognition software automatically.".into());
    };
    let settings = store.settings()?;
    crate::recognition_pause::set_pause_minutes(settings.recognition_pause_minutes);
    let service = service();
    let _permit = service.gate.lock().await;
    // Nothing is fetched for a request that may not go out.
    service.admit(automatic)?;
    let wav = env::temp_dir().join(format!("burrata-radio-{}.wav", uuid::Uuid::new_v4()));
    // FFmpeg never opens the station URL: the body is fetched through the
    // destination policy and piped in, and only audio containers are demuxed.
    let capture_failed =
        || "Could not capture a short audio excerpt from the selected radio stream.".to_string();
    let builtin = crate::radio::get_radio_stations()
        .iter()
        .any(|s| s.id == station.id && s.stream_url == station.stream_url);
    let trust = crate::radio::StationTrust::for_station(&station.id, &station.stream_url, builtin);
    let Ok(Ok(opened)) = tokio::time::timeout(
        Duration::from_secs(25),
        crate::radio::open_station_capture(&station.stream_url, &trust),
    )
    .await
    else {
        return Err(capture_failed());
    };
    let (mut response, segments) = match opened {
        crate::radio::StationCapture::Stream(response) => (Some(response), None),
        crate::radio::StationCapture::Segments(bytes) => (None, Some(bytes)),
    };
    let mut capture =
        tokio::process::Command::new(tools::executable(&settings.ffmpeg_path, "ffmpeg"));
    tools::configure_no_console_tokio(&mut capture);
    capture
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-protocol_whitelist",
            "pipe",
            "-format_whitelist",
            tools::INPUT_FORMATS,
            "-i",
            "pipe:0",
        ])
        .args([
            "-t",
            &SONGREC_CAPTURE_SECONDS.to_string(),
            "-vn",
            "-ac",
            "2",
            "-ar",
            "44100",
            "-fs",
            "4000000",
            "-f",
            "wav",
        ])
        .arg(&wav)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let Ok(mut child) = capture.spawn() else {
        return Err(capture_failed());
    };
    let mut stdin = child.stdin.take();
    let feed = async {
        use tokio::io::AsyncWriteExt;
        let mut total = 0usize;
        if let Some(bytes) = segments {
            if let Some(pipe) = stdin.as_mut() {
                let _ = pipe.write_all(&bytes).await;
            }
            drop(stdin.take());
            return;
        }
        let Some(mut response) = response else { return };
        while let Ok(Some(bytes)) = response.chunk().await {
            total += bytes.len();
            let Some(pipe) = stdin.as_mut() else { break };
            // FFmpeg closes the pipe once it has its seconds: not an error.
            if pipe.write_all(&bytes).await.is_err() || total > 16 * 1024 * 1024 {
                break;
            }
        }
        drop(stdin.take());
    };
    let captured = tokio::time::timeout(Duration::from_secs(30), async {
        let (_, status) = tokio::join!(feed, child.wait());
        status
    })
    .await;
    if !matches!(captured, Ok(Ok(status)) if status.success()) {
        let _ = fs::remove_file(&wav);
        return Err(capture_failed());
    }
    let output = run_songrec(&songrec, &wav, service).await;
    let _ = fs::remove_file(&wav);
    parse_songrec_output(station, output?)
}

/// Recognize the last audible PCM sample supplied by the playback tap. This
/// deliberately accepts a WAV path and never opens the station stream. The
/// same per-station cache/cooldown and global SongRec gate used by automatic
/// station recognition apply here.
pub async fn recognize_played_sample(
    station: &RadioStation,
    wav_path: &Path,
    manual: bool,
) -> Result<(Option<RadioTrackMetadata>, Option<String>), String> {
    let wav_path = wav_path.to_path_buf();
    recognize_played_sample_with_capture(station, manual, || async move { Ok(wav_path) }).await
}

/// Identify a caller-captured WAV without reopening a station stream or
/// consulting/updating the station-keyed radio metadata cache.
pub async fn recognize_captured_sample_uncached(
    station: &RadioStation,
    wav_path: &Path,
) -> Result<Option<RadioTrackMetadata>, String> {
    recognize_captured_sample_guarded(station, wav_path, || Ok(())).await
}

async fn with_checked_songrec_gate<T>(
    gate: &tokio::sync::Mutex<()>,
    check: impl Fn() -> Result<(), String>,
    operation: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    check()?;
    let _permit = gate.lock().await;
    // Waiting for another recognition must never retain stale consent.
    check()?;
    operation.await
}

pub async fn recognize_captured_sample_guarded(
    station: &RadioStation,
    wav_path: &Path,
    check: impl Fn() -> Result<(), String>,
) -> Result<Option<RadioTrackMetadata>, String> {
    let Some(songrec) = find_executable(&["songrec", "SongRec"]) else {
        return Err("SongRec is not installed. Burrata will not install recognition software automatically.".into());
    };
    let service = service();
    let output = with_checked_songrec_gate(&service.gate, check, async {
        service.admit(true)?;
        run_songrec(&songrec, wav_path, service).await
    })
    .await?;
    parse_songrec_output(station, output)
}

/// Uncached recognition with cooperative cancellation. Callers must await this
/// future after signalling cancellation so child reaping precedes WAV cleanup.
pub async fn recognize_captured_sample_cancellable(
    station: &RadioStation,
    wav_path: &Path,
    cancel: watch::Receiver<bool>,
) -> Result<Option<RadioTrackMetadata>, String> {
    let Some(songrec) = find_executable(&["songrec", "SongRec"]) else {
        return Err("SongRec is not installed. Burrata will not install recognition software automatically.".into());
    };
    let output = run_songrec_cancellable(
        &songrec,
        wav_path,
        cancel,
        service(),
        false,
        &|| true,
        Duration::from_secs(45),
    )
    .await?;
    parse_songrec_output(station, output)
}

/// Playback-identification variant that preserves the validated Shazam
/// reference offset needed for an explicit, user-invoked lyric sync action.
pub async fn recognize_captured_sample_with_offset_cancellable(
    station: &RadioStation,
    wav_path: &Path,
    cancel: watch::Receiver<bool>,
    automatic: bool,
) -> Result<Option<SongRecRecognition>, String> {
    let Some(songrec) = find_executable(&["songrec", "SongRec"]) else {
        return Err("SongRec is not installed. Burrata will not install recognition software automatically.".into());
    };
    let output = run_songrec_cancellable(
        &songrec,
        wav_path,
        cancel,
        service(),
        automatic,
        &|| true,
        Duration::from_secs(45),
    )
    .await?;
    parse_songrec_output_with_offset(station, output)
}

async fn recognition_cancelled(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

async fn run_songrec_cancellable(
    songrec: &Path,
    wav: &Path,
    mut cancel: watch::Receiver<bool>,
    service: &Service,
    automatic: bool,
    wanted: &(dyn Fn() -> bool + Sync),
    deadline: Duration,
) -> Result<Vec<u8>, String> {
    let expires = tokio::time::Instant::now() + deadline;
    let _permit = tokio::select! {
        biased;
        _ = recognition_cancelled(&mut cancel) => return Err("Audio identification was cancelled".into()),
        permit = tokio::time::timeout_at(expires, service.gate.lock()) => permit
            .map_err(|_| "SongRec was busy for too long".to_owned())?,
    };
    let mut command = tokio::process::Command::new(songrec);
    tools::configure_no_console_tokio(&mut command);
    command
        .arg("recognize")
        .arg("--json")
        .arg(wav)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    let retry_until = expires.min(tokio::time::Instant::now() + Duration::from_millis(250));
    let mut child = loop {
        if *cancel.borrow() {
            return Err("Audio identification was cancelled".into());
        }
        service.admit(automatic)?;
        if !wanted() {
            return Err("Song recognition was turned off".into());
        }
        match command.spawn() {
            Ok(child) => break child,
            // A concurrent fork can briefly inherit a writer to a newly installed executable.
            #[cfg(unix)]
            Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) => {
                tokio::select! {
                    biased;
                    _ = recognition_cancelled(&mut cancel) => return Err("Audio identification was cancelled".into()),
                    _ = tokio::time::sleep_until(retry_until) => return Err("SongRec could not start recognition.".into()),
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
            Err(_) => return Err("SongRec could not start recognition.".into()),
        }
    };
    let stdout = child.stdout.take().ok_or("SongRec output is unavailable")?;
    let stderr = child.stderr.take().ok_or("SongRec output is unavailable")?;
    // Recognition JSON is small. Bound hostile/broken recognizer output while
    // reading concurrently so a full pipe cannot prevent child completion.
    let work = async {
        let read = async {
            let mut bytes = Vec::new();
            stdout.take(1024 * 1024 + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > 1024 * 1024 {
                return Err(std::io::Error::other("recognition output exceeded limit"));
            }
            Ok(bytes)
        };
        tokio::try_join!(child.wait(), read, read_stderr(stderr))
    };
    let result = tokio::select! {
        biased;
        _ = recognition_cancelled(&mut cancel) => Err("Audio identification was cancelled".to_owned()),
        result = tokio::time::timeout_at(expires, work) => match result {
            Ok(Ok((status, bytes, errors))) => service
                .note(read_answer(status.code(), &bytes, &errors))
                .map(|()| bytes),
            Ok(Err(_)) => Err(crate::recognition_pause::FAILED.to_owned()),
            Err(_) => Err("SongRec did not return a recognition result in time.".to_owned()),
        },
    };
    if result.is_err() {
        // Explicit kill+wait is the primary cleanup; kill_on_drop is only the
        // backup if the owning task itself is forcibly aborted.
        let _ = child.start_kill();
        match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
            Ok(Ok(_)) => {}
            _ => return Err("SongRec cleanup did not finish within two seconds.".into()),
        }
    }
    result
}

/// Variant for callers that must acquire a short PCM snapshot. Recognition
/// policy is checked before `capture` runs, so cooldown/cache hits do not read
/// or write another sample.
pub async fn recognize_played_sample_with_capture<F, Fut>(
    station: &RadioStation,
    manual: bool,
    capture: F,
) -> Result<(Option<RadioTrackMetadata>, Option<String>), String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<std::path::PathBuf, String>>,
{
    let mode = if manual {
        RecognitionMode::Manual
    } else {
        RecognitionMode::Automatic
    };
    recognize_station_track_with(station, mode, || async move {
        let Some(songrec) = find_executable(&["songrec", "SongRec"]) else {
            return Err("SongRec is not installed. Burrata will not install recognition software automatically.".into());
        };
        let service = service();
        let _permit = service.gate.lock().await;
        service.admit(!manual)?;
        let wav_path = capture().await?;
        let output = run_songrec(&songrec, &wav_path, service).await;
        parse_songrec_output(station, output?)
    })
    .await
}

/// One planned look at the playing stream with one window of `seconds`. `wanted` is asked again
/// right before the request goes out.
pub async fn recognize_played_samples_once<F, Fut>(
    station: &RadioStation,
    seconds: f64,
    cancel: watch::Receiver<bool>,
    wanted: &(dyn Fn() -> bool + Sync),
    capture: F,
) -> Result<(Option<SongRecRecognition>, Option<String>), String>
where
    F: FnMut(f64) -> Fut,
    Fut: Future<Output = Result<std::path::PathBuf, String>>,
{
    let mode = RecognitionMode::LivePlanned;
    recognize_played_windows(
        station,
        mode,
        &[seconds],
        cancel,
        wanted,
        capture,
        service(),
        || find_executable(&["songrec", "SongRec"]),
    )
    .await
}

/// Manual requests bypass automatic cooldowns while retaining serial bounded attempts.
pub async fn recognize_played_samples_progressively_manual<F, Fut>(
    station: &RadioStation,
    cancel: watch::Receiver<bool>,
    capture: F,
) -> Result<(Option<RadioTrackMetadata>, Option<String>), String>
where
    F: FnMut(f64) -> Fut,
    Fut: Future<Output = Result<std::path::PathBuf, String>>,
{
    let (found, note) = recognize_played_windows(
        station,
        RecognitionMode::Manual,
        &crate::radio::RECOGNITION_CAPTURE_WINDOWS,
        cancel,
        &|| true,
        capture,
        service(),
        || find_executable(&["songrec", "SongRec"]),
    )
    .await?;
    Ok((found.map(|found| found.metadata), note))
}

async fn recognize_played_windows<F, Fut>(
    station: &RadioStation,
    mode: RecognitionMode,
    windows: &[f64],
    cancel: watch::Receiver<bool>,
    wanted: &(dyn Fn() -> bool + Sync),
    mut capture: F,
    recognizer: &Service,
    executable: impl Fn() -> Option<std::path::PathBuf>,
) -> Result<(Option<SongRecRecognition>, Option<String>), String>
where
    F: FnMut(f64) -> Fut,
    Fut: Future<Output = Result<std::path::PathBuf, String>>,
{
    let automatic = mode != RecognitionMode::Manual;
    // These modes never answer from the cache, so a track always has its recognition beside it.
    let mut found = None;
    let full = &mut found;
    let (_, note) = recognize_station_track_with(station, mode, || async move {
        let paused = recognizer.admit(true).is_err();
        for (index, &seconds) in windows.iter().enumerate() {
            // Only the first sample is an explicit request. A retry must respect any new refusal too.
            if index > 0 && (paused || recognizer.admit(true).is_err()) { break; }
            let guarded = automatic || index > 0;
            if *cancel.borrow() { return Err("Audio identification was cancelled".into()); }
            // SongRec defaults to ten seconds between its live requests. Keep
            // retries similarly bounded rather than hammering the service.
            if index > 0 {
                let mut retry_cancel = cancel.clone();
                tokio::select! {
                    _ = recognition_cancelled(&mut retry_cancel) => return Err("Audio identification was cancelled".into()),
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {},
                }
            }
            recognizer.admit(guarded)?;
            let Some(songrec) = executable() else {
                return Err("SongRec is not installed".into());
            };
            let path = capture(seconds).await?;
            let output = run_songrec_cancellable(&songrec, &path, cancel.clone(), recognizer, guarded, wanted, Duration::from_secs(12)).await?;
            if let Some(recognized) = parse_songrec_output_with_offset(station, output)? {
                let track = recognized.metadata.clone();
                *full = Some(recognized);
                return Ok(Some(track));
            }
        }
        Ok(None)
    }).await?;
    Ok((found, note))
}

/// Keep the start of the error text and read the rest, so that a full pipe cannot stop the child.
async fn read_stderr(mut stderr: tokio::process::ChildStderr) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    (&mut stderr).take(16 * 1024).read_to_end(&mut kept).await?;
    tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
    Ok(kept)
}

/// The caller holds the gate and was admitted.
async fn run_songrec(songrec: &Path, wav: &Path, service: &Service) -> Result<Vec<u8>, String> {
    let mut command = tokio::process::Command::new(songrec);
    tools::configure_no_console_tokio(&mut command);
    let command = command
        .arg("recognize")
        .arg("--json")
        .arg(wav)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(45), command.output()).await;
    let Ok(Ok(output)) = output else {
        return Err("SongRec did not return a recognition result in time.".into());
    };
    service.note(read_answer(
        output.status.code(),
        &output.stdout,
        &output.stderr,
    ))?;
    Ok(output.stdout)
}

fn parse_songrec_output(
    station: &RadioStation,
    stdout: Vec<u8>,
) -> Result<Option<RadioTrackMetadata>, String> {
    Ok(parse_songrec_output_with_offset(station, stdout)?.map(|result| result.metadata))
}

fn parse_songrec_output_with_offset(
    station: &RadioStation,
    stdout: Vec<u8>,
) -> Result<Option<SongRecRecognition>, String> {
    // SongRec emits no JSON when it has no match. Empty output is a clean
    // no-result; nonempty malformed output is an explicit provider failure.
    if stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let Ok(value) = serde_json::from_slice::<Value>(&stdout) else {
        return Err("SongRec returned a nonempty response that was not valid JSON.".into());
    };
    let track = value.get("track").unwrap_or(&value);
    let title = clean_songrec_field(
        track["title"]
            .as_str()
            .or_else(|| track["heading"].as_str()),
    );
    let fallback_artists = track["artists"].as_array().and_then(|artists| {
        if artists.is_empty() || artists.len() > 32 {
            return None;
        }
        artists
            .iter()
            .map(|artist| clean_songrec_field(artist["name"].as_str()))
            .collect::<Option<Vec<_>>>()
            .map(|names| names.join(", "))
    });
    let artist = clean_songrec_field(
        track["subtitle"]
            .as_str()
            .or_else(|| track["artist"].as_str())
            .or(fallback_artists.as_deref()),
    );
    let (Some(title), Some(artist)) = (title, artist) else {
        return Ok(None);
    };
    crate::lyrics::retain_shazam_lyrics(track);
    let metadata = RadioTrackMetadata {
        identifiers: Some(crate::recording_identity::RecognitionIdentifiers::from_songrec(track)),
        station_id: station.id.clone(),
        artist,
        title,
        album: None,
        year: None,
        artwork_url: ["coverart", "coverarthq"]
            .into_iter()
            .find_map(|key| safe_recognition_artwork_url(track["images"][key].as_str())),
        source_url: station.source_url.clone(),
        observed_at: Some(chrono::Utc::now().to_rfc3339()),
        metadata_confidence: "SongRec audio-fingerprint result; catalog identity unverified".into(),
    };
    let first_match = value["matches"]
        .as_array()
        .and_then(|matches| matches.first());
    // `matches[0]` and `track` are associated by their position in this single
    // Shazam response (as used by ShazamIO); their opaque IDs can differ.
    let match_offset_seconds = first_match
        .and_then(|matched| matched["offset"].as_f64())
        .and_then(bounded_songrec_match_offset);
    // `timeskew` is a fractional timeline-rate difference. A single offset
    // cannot safely synchronize lines when the recognized excerpt is played
    // at another rate. Keep only finite, plausible fractions, and provide an
    // anchor only when the skew is explicitly present and negligible.
    let match_time_skew = first_match
        .and_then(|matched| matched["timeskew"].as_f64())
        .and_then(finite_songrec_time_skew);
    let reference_offset_seconds = match_offset_seconds;
    let match_offset_seconds = match_offset_seconds
        .filter(|_| match_time_skew.is_some_and(|skew| skew.abs() <= MAX_SHAZAM_SYNC_SKEW));
    Ok(Some(SongRecRecognition {
        metadata,
        reference_offset_seconds,
        match_offset_seconds,
        match_time_skew,
    }))
}

fn bounded_songrec_match_offset(offset: f64) -> Option<f64> {
    (offset.is_finite() && (0.0..=MAX_SHAZAM_OFFSET_SECONDS).contains(&offset)).then_some(offset)
}

fn finite_songrec_time_skew(skew: f64) -> Option<f64> {
    skew.is_finite().then_some(skew)
}

/// Preserve only bounded network image URLs supplied by recognition itself.
pub fn safe_recognition_artwork_url(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.is_empty()
        || value.len() > 4096
        || value.chars().any(char::is_control)
        || value.trim() != value
    {
        return None;
    }
    let url = reqwest::Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| value.to_owned())
}

fn clean_songrec_field(value: Option<&str>) -> Option<String> {
    let value = value?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!value.is_empty() && value.chars().count() <= 300 && !value.chars().any(char::is_control))
        .then_some(value)
}

fn find_executable(names: &[&str]) -> Option<std::path::PathBuf> {
    names
        .iter()
        .map(|name| tools::executable(name, name))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    fn meta(title: &str) -> RadioTrackMetadata {
        RadioTrackMetadata {
            identifiers: None,
            station_id: "mansion".into(),
            artist: "Empire of the Sun".into(),
            title: title.into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: String::new(),
            observed_at: None,
            metadata_confidence: "SongRec".into(),
        }
    }

    #[test]
    fn station_identity_accumulates_details_without_erasing_real_versions() {
        let tag = meta("Walking on a Dream!");
        let mut shown = tag.clone();
        for version in ["LP", "Album", "Single", "Original"] {
            let mut found = meta(&format!("Walking on a Dream ({version} Version)"));
            found.artist.push_str(" feat. Guest");
            found.album = Some("Album".into());
            found.identifiers.get_or_insert_with(Default::default).isrc =
                Some("USAAA0000001".into());
            shown = adopt_identification("steady-tag", 1, Some(&shown), Some(found)).unwrap();
            assert_eq!(shown.title, tag.title);
            assert_eq!(shown.artist, tag.artist);
            assert_eq!(shown.album.as_deref(), Some("Album"));
        }
        for version in ["Live", "Remix", "Acoustic"] {
            assert!(!same_radio_airing(
                &shown,
                &meta(&format!("Walking on a Dream ({version})"))
            ));
        }
        let mut other = tag.clone();
        other.identifiers.get_or_insert_with(Default::default).isrc = Some("USAAA0000002".into());
        assert!(!same_radio_airing(&shown, &other));
        assert_eq!(
            adopt_identification("steady-tag", 1, Some(&shown), Some(other.clone())),
            Some(other)
        );
    }

    #[test]
    fn a_plain_recognition_never_replaces_the_station_remix() {
        let icy = meta("Walking on a Dream (Kascade mix)");
        let remix = settle_identification(Some(&icy), meta("Walking On A Dream (Kaskade Remix)"));
        assert_eq!(remix.title, "Walking On A Dream (Kaskade Remix)");
        let plain = settle_identification(Some(&icy), meta("Walking on a Dream"));
        assert_eq!(plain.title, "Walking on a Dream (Kascade mix)");
    }

    #[test]
    fn the_exact_mansionnet_sequence_keeps_the_remix_through_the_plain_result() {
        let icy = meta("Walking on a Dream (Kascade mix)");
        let first = adopt_identification(
            "mansion-seq",
            1,
            Some(&icy),
            Some(meta("Walking On A Dream (Kaskade Remix)")),
        )
        .unwrap();
        assert_eq!(first.title, "Walking On A Dream (Kaskade Remix)");
        // The station tag is unchanged; the later plain result is a downgrade of both the tag and the earlier match.
        let second = adopt_identification(
            "mansion-seq",
            1,
            Some(&icy),
            Some(meta("Walking on a Dream")),
        )
        .unwrap();
        assert_eq!(second.title, "Walking on a Dream (Kascade mix)");
        // Without a station tag the earlier recognition is the established identity.
        let third =
            adopt_identification("mansion-seq", 1, None, Some(meta("Walking on a Dream"))).unwrap();
        assert_eq!(third.title, "Walking on a Dream (Kascade mix)");
        // A genuinely different song switches.
        let other =
            adopt_identification("mansion-seq", 1, None, Some(meta("Standing on the Shore")))
                .unwrap();
        assert_eq!(other.title, "Standing on the Shore");
    }

    #[test]
    fn a_more_specific_recognition_upgrades_a_plain_station_tag() {
        let plain = meta("Walking on a Dream");
        let remix = settle_identification(Some(&plain), meta("Walking on a Dream (Kaskade Remix)"));
        assert!(remix.title.contains("Kaskade"));
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn revoked_consent_after_gate_wait_never_polls_recognizer() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let held = gate.lock().await;
        let allowed = Arc::new(AtomicBool::new(true));
        let submitted = Arc::new(AtomicBool::new(false));
        let (entered, waiting) = tokio::sync::oneshot::channel();
        let work = {
            let gate = gate.clone();
            let allowed = allowed.clone();
            let submitted = submitted.clone();
            tokio::spawn(async move {
                let entered = std::sync::Mutex::new(Some(entered));
                super::with_checked_songrec_gate(
                    &gate,
                    || {
                        // Read the initial consent before waking the revoker,
                        // so this fixture necessarily reaches the held gate.
                        let result = if allowed.load(Ordering::SeqCst) {
                            Ok(())
                        } else {
                            Err("consent revoked".into())
                        };
                        if let Some(entered) = entered.lock().unwrap().take() {
                            let _ = entered.send(());
                        }
                        result
                    },
                    async {
                        submitted.store(true, Ordering::SeqCst);
                        Ok(())
                    },
                )
                .await
            })
        };
        waiting.await.unwrap();
        allowed.store(false, Ordering::SeqCst);
        drop(held);
        assert_eq!(work.await.unwrap().unwrap_err(), "consent revoked");
        assert!(!submitted.load(Ordering::SeqCst));
    }

    #[cfg(unix)]
    async fn fake_songrec_cleanup(cancel_after_ready: bool) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-songrec");
        let wav = dir.path().join("sample.wav");
        let marker = dir.path().join("sample.wav.pid");
        std::fs::write(&wav, b"owned disposable WAV").unwrap();
        // exec preserves the handshake PID and avoids creating grandchildren.
        std::fs::write(
            &script,
            "#!/bin/sh\necho $$ > \"$3.pid\"\nexec /bin/sleep 3\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (tx, rx) = watch::channel(false);
        let service = std::sync::Arc::new(Service::default());
        let owned_service = service.clone();
        let owned_wav = wav.clone();
        let work = tokio::spawn(async move {
            run_songrec_cancellable(
                &script,
                &owned_wav,
                rx,
                &owned_service,
                false,
                &|| true,
                if cancel_after_ready {
                    Duration::from_secs(2)
                } else {
                    Duration::from_millis(300)
                },
            )
            .await
        });
        let pid = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(text) = std::fs::read_to_string(&marker) {
                    if let Ok(pid) = text.trim().parse::<libc::pid_t>() {
                        break pid;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        if cancel_after_ready {
            tx.send_replace(true);
        }
        let result = tokio::time::timeout(Duration::from_secs(3), work)
            .await
            .unwrap()
            .unwrap();
        let error = result.unwrap_err();
        assert!(
            error.contains(if cancel_after_ready {
                "cancelled"
            } else {
                "in time"
            }),
            "{error}"
        );
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "owned recognizer must be gone before return"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        // waitpid ECHILD additionally proves the owned child was reaped.
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        std::fs::remove_file(&wav).unwrap();
        assert!(service.gate.try_lock().is_ok());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn songrec_waits_for_a_transient_executable_writer() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-songrec");
        fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let writer = fs::OpenOptions::new().write(true).open(&script).unwrap();
        let (_keep, cancel) = watch::channel(false);
        let service = Service::default();
        let (result, ()) = tokio::join!(
            biased;
            run_songrec_cancellable(
                &script, Path::new("unused.wav"), cancel, &service, false, &|| true,
                Duration::from_secs(5),
            ),
            async { drop(writer) }
        );
        assert!(result.unwrap().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn paused_played_audio_sends_one_manual_sample_and_no_poll_sample() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-songrec");
        let calls = dir.path().join("calls");
        fs::write(&script, "#!/bin/sh\necho request >> \"$3\"\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let service = Service::default();
        let _ = service.note(crate::recognition_pause::Answer::RateLimited(Some(
            Duration::from_secs(600),
        )));
        let (_keep, cancel) = watch::channel(false);
        for mode in [RecognitionMode::LivePlanned, RecognitionMode::Manual] {
            let mut station = station();
            station.id = uuid::Uuid::new_v4().to_string();
            let result = recognize_played_windows(
                &station,
                mode,
                &crate::radio::RECOGNITION_CAPTURE_WINDOWS,
                cancel.clone(),
                &|| true,
                |_| std::future::ready(Ok(calls.clone())),
                &service,
                || Some(script.clone()),
            )
            .await;
            if mode == RecognitionMode::LivePlanned {
                assert_eq!(result.unwrap_err(), crate::recognition_pause::BUSY);
                assert!(!calls.exists());
            } else {
                assert!(result.unwrap().0.is_none());
                assert_eq!(fs::read_to_string(&calls).unwrap(), "request\n");
            }
            assert!(service.admit(true).is_err());
        }
    }

    /// No match, refusal and failure of the recognizer are three different things.
    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_refusal_pauses_automatic_recognition() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-songrec");
        let service = Service::default();
        let run = async |body: &str, automatic: bool| {
            // Written beside and moved in place: a file being written cannot be run.
            let next = dir.path().join("next");
            std::fs::write(&next, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&next, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::rename(&next, &script).unwrap();
            let (_keep, cancel) = watch::channel(false);
            let wav = Path::new("unused.wav");
            let limit = Duration::from_secs(5);
            run_songrec_cancellable(&script, wav, cancel, &service, automatic, &|| true, limit)
                .await
        };
        // No match: a normal answer.
        assert_eq!(run("exit 0", true).await.unwrap(), b"");
        // A technical failure is no refusal; the next check goes out.
        let failed = run("echo 'error sending request' >&2; exit 2", true).await;
        assert_eq!(failed.unwrap_err(), crate::recognition_pause::FAILED);
        assert!(run("exit 0", true).await.is_ok());
        // Refused: automatic checks stop before the program is started, a person may try.
        let refusal = r#"echo '{"error":"rateLimited","retryAfter":"60"}'; exit 75"#;
        assert_eq!(
            run(refusal, true).await.unwrap_err(),
            crate::recognition_pause::BUSY
        );
        let marker = dir.path().join("ran");
        let touch = format!("touch '{}'", marker.display());
        assert_eq!(
            run(&touch, true).await.unwrap_err(),
            crate::recognition_pause::BUSY
        );
        assert!(!marker.exists());
        assert!(run(&touch, false).await.is_ok());
        assert!(marker.exists());
        // Answered, and the automatic checks still wait.
        assert!(run("exit 0", true).await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn turning_recognition_off_stops_a_request_that_was_waiting() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let (script, calls) = (dir.path().join("fake"), dir.path().join("calls"));
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho >> '{}'\n", calls.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (service, on) = (Service::default(), AtomicBool::new(true));
        let (_keep, cancel) = watch::channel(false);
        let wanted = || on.load(Ordering::Relaxed);
        let ask = || {
            let (wav, limit) = (Path::new("unused.wav"), Duration::from_secs(5));
            run_songrec_cancellable(&script, wav, cancel.clone(), &service, true, &wanted, limit)
        };
        assert!(ask().await.is_ok());
        let busy = service.gate.lock().await;
        let mut waiting = std::pin::pin!(ask());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut waiting)
                .await
                .is_err()
        );
        on.store(false, Ordering::Relaxed);
        drop(busy);
        assert!(waiting.await.is_err());
        assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellable_songrec_reaps_owned_child_before_wav_cleanup() {
        fake_songrec_cleanup(true).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timed_out_songrec_reaps_owned_child_before_wav_cleanup() {
        fake_songrec_cleanup(false).await;
    }

    #[tokio::test]
    async fn cancelled_songrec_gate_wait_never_spawns_or_unlocks_other_owner() {
        let service = Service::default();
        let permit = service.gate.lock().await;
        let (tx, rx) = watch::channel(false);
        let work = run_songrec_cancellable(
            Path::new("nonexistent-owned-fixture"),
            Path::new("unused"),
            rx,
            &service,
            false,
            &|| true,
            Duration::from_secs(1),
        );
        tokio::pin!(work);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(std::future::Future::poll(
                work.as_mut(),
                cx
            )))
            .await
            .is_pending()
        );
        tx.send_replace(true);
        assert!(tokio::time::timeout(Duration::from_millis(100), work)
            .await
            .unwrap()
            .unwrap_err()
            .contains("cancelled"));
        assert!(service.gate.try_lock().is_err());
        drop(permit);
    }

    use super::*;

    #[tokio::test]
    async fn manual_progressive_cancel_stops_before_pcm_capture_or_provider_request() {
        let mut station = station();
        station.id = format!("cancel-progressive-{}", uuid::Uuid::new_v4());
        let (_sender, cancelled) = watch::channel(true);
        let result =
            recognize_played_samples_progressively_manual(&station, cancelled, |_seconds| async {
                panic!("cancelled identification must not capture or contact the provider");
                #[allow(unreachable_code)]
                Ok::<std::path::PathBuf, String>(std::path::PathBuf::new())
            })
            .await;
        assert!(result.unwrap_err().contains("cancelled"));
    }

    fn station() -> RadioStation {
        RadioStation {
            id: "test-station".into(),
            name: "Test Station".into(),
            stream_url: "https://radio.example/live".into(),
            source_url: "https://radio.example/listen".into(),
            provider: Some("custom".into()),
            country: None,
            tags: None,
            homepage_url: Some("https://radio.example/".into()),
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: true,
        }
    }

    fn test_store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("radio-metadata.sqlite"))
                .unwrap();
        let mut stations = vec![];
        stations.push(station());
        store
            .set_json_preference("radioStations.v1", &serde_json::to_value(stations).unwrap())
            .unwrap();
        (directory, store)
    }

    #[test]
    fn description_parser_accepts_standard_meta_tags_and_caps_text() {
        assert_eq!(
            parse_station_description(
                "<meta name='description' content='  Local  radio &amp; music  '>"
            ),
            Some("Local radio & music".into())
        );
        assert_eq!(
            parse_station_description("<meta property='og:description' content='A station'>"),
            Some("A station".into())
        );
        assert!(parse_station_description(&format!(
            "<meta name='description' content='{}'>",
            "x".repeat(501)
        ))
        .is_none());
    }

    #[test]
    fn curated_station_descriptions_cover_homepages_without_meta_tags() {
        assert_eq!(
            curated_description(&station()),
            None,
            "custom stations should not receive invented descriptions"
        );
        let north = RadioStation {
            id: "the-north".into(),
            name: "The North 103.3".into(),
            stream_url: "https://thenorth1033.streamguys1.com/live".into(),
            source_url: "https://www.thenorth1033.org/listen-live".into(),
            provider: Some("internet_radio".into()),
            country: Some("United States".into()),
            tags: None,
            homepage_url: Some("https://www.thenorth1033.org/".into()),
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: false,
        };
        assert_eq!(
            curated_description(&north).as_deref(),
            Some("Community public radio serving Duluth–Superior.")
        );
    }

    #[test]
    fn homepage_fetch_policy_requires_public_https_host() {
        assert!(public_host("thenorth1033.org"));
        assert!(!public_host("localhost"));
        assert!(!public_host("192.168.1.2"));
        assert!(!public_host("::1"));
    }

    #[test]
    fn icy_stream_metadata_requires_a_nonempty_reported_track() {
        assert_eq!(
            parse_icy_stream_title("StreamTitle='Artist - Song';"),
            Some("Artist - Song".into())
        );
        assert_eq!(parse_icy_stream_title("StreamTitle='';"), None);
        assert_eq!(parse_icy_stream_title("StreamTitle=broken;"), None);
        let track = icy_track_metadata(&station(), "Artist - Song");
        assert_eq!(track.artist, "Artist");
        assert_eq!(track.title, "Song");
        assert!(track.observed_at.is_some());
    }

    #[test]
    fn a_long_icy_title_splits_at_the_first_dash_and_keeps_the_qualifiers_with_the_title() {
        let track = icy_track_metadata(
            &station(),
            "Cassius - Toop Toop (Mousse T. Remix) [Because Music]",
        );
        assert_eq!(track.artist, "Cassius");
        assert_eq!(track.title, "Toop Toop (Mousse T. Remix) [Because Music]");
        // A dash inside the title stays in the title.
        let track = icy_track_metadata(&station(), "Daft Punk - Around the World - Radio Edit");
        assert_eq!(track.artist, "Daft Punk");
        assert_eq!(track.title, "Around the World - Radio Edit");
        // No separator: the whole line is the title.
        let track = icy_track_metadata(&station(), "Morning show jingle");
        assert_eq!(track.artist, "");
        assert_eq!(track.title, "Morning show jingle");
    }

    #[test]
    fn nova_branding_as_artist_is_not_a_song() {
        let mut nova = station();
        nova.name = "Radio Nova".into();
        assert!(is_station_branding_title(
            &nova,
            &icy_track_metadata(&nova, "Radio Nova - Le Grand Mix")
        ));
        assert!(!is_station_branding_title(
            &nova,
            &icy_track_metadata(&nova, "Cassius - I <3 U So")
        ));
    }

    #[test]
    fn songrec_cover_art_is_preserved_without_guessing_or_local_urls() {
        let station = station();
        let cover = "https://is1-ssl.mzstatic.com/image/thumb/Music/cover/400x400cc.jpg";
        let parse = |images: Value| {
            parse_songrec_output(
                &station,
                serde_json::to_vec(&serde_json::json!({"track":{
                    "title":"Song", "subtitle":"Artist", "images":images
                }}))
                .unwrap(),
            )
            .unwrap()
            .unwrap()
        };
        let recognized =
            parse(serde_json::json!({"coverart":cover,"coverarthq":"https://cdn.example/hq.jpg"}));
        assert_eq!(recognized.artwork_url.as_deref(), Some(cover));
        assert_eq!(
            crate::radio::radio_song_track(&station, &recognized)
                .artwork_url
                .as_deref(),
            Some(cover)
        );
        assert_eq!(
            parse(serde_json::json!({"coverarthq":cover}))
                .artwork_url
                .as_deref(),
            Some(cover)
        );
        for invalid in [
            "file:///tmp/private.jpg",
            "data:image/png;base64,AAA",
            "javascript:alert(1)",
            "https://user:secret@example.com/image",
            "https://",
            "https://example.com/\nimage",
        ] {
            assert_eq!(
                parse(serde_json::json!({"coverart":invalid})).artwork_url,
                None
            );
        }
        assert_eq!(
            parse(serde_json::json!({"coverart":"x".repeat(4097)})).artwork_url,
            None
        );
        assert_eq!(
            parse(serde_json::json!({"background":cover})).artwork_url,
            None
        );
        assert_eq!(parse(Value::Null).artwork_url, None);
    }

    #[test]
    fn first_station_poll_after_audio_identification_cannot_revive_conflicting_tag() {
        let mut station = station();
        station.id = format!("first-poll-{}", uuid::Uuid::new_v4());
        let identified = icy_track_metadata(&station, "Artist - Heard Song");
        let stale = icy_track_metadata(&station, "Cassius - I <3 U So");
        record_played_radio_identification(&station.id, 1, Some(&identified));
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 1, Some(stale.clone())),
            Some(identified)
        );
        played_radio_evidence()
            .lock()
            .unwrap()
            .get_mut(&(station.id.clone(), 1))
            .unwrap()
            .audio
            .as_mut()
            .unwrap()
            .1 = Instant::now() - Duration::from_secs(46);
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 1, Some(stale)),
            None
        );
        let changed = icy_track_metadata(&station, "New Artist - Next Song");
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 1, Some(changed.clone())),
            Some(changed)
        );
    }

    #[test]
    fn repeated_station_tag_cannot_replace_new_audible_match() {
        let mut station = station();
        station.id = format!("reconcile-{}", uuid::Uuid::new_v4());
        let stale = icy_track_metadata(&station, "Cassius - I <3 U So");
        let identified = icy_track_metadata(&station, "Otis Redding & Carla Thomas - Tramp");
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 1, Some(stale.clone())),
            Some(stale.clone())
        );
        record_played_radio_identification(&station.id, 1, Some(&identified));
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 1, Some(stale.clone())),
            Some(identified)
        );
        // Once the audible proof expires, return no current song rather than
        // reviving the quarantined Cassius tag.
        played_radio_evidence()
            .lock()
            .unwrap()
            .get_mut(&(station.id.clone(), 1))
            .unwrap()
            .audio
            .as_mut()
            .unwrap()
            .1 = Instant::now() - Duration::from_secs(46);
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 1, Some(stale.clone())),
            None
        );
        // A new playback generation has no old proof or quarantine.
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 2, Some(stale.clone())),
            Some(stale)
        );
        // A changed station report is fresh evidence and is not suppressed.
        let fresh = icy_track_metadata(&station, "New Artist - New Song");
        assert_eq!(
            reconcile_played_radio_metadata(&station.id, 1, Some(fresh.clone())),
            Some(fresh)
        );
    }

    #[test]
    fn live_automatic_recognition_does_not_reuse_previous_song_cache() {
        let now = Instant::now();
        let cached = RecognitionState {
            attempted_at: now - Duration::from_secs(31),
            live: false,
            in_flight: false,
            cached: Some((
                icy_track_metadata(&station(), "Artist - Old Song"),
                now + Duration::from_secs(90),
            )),
        };
        assert!(matches!(
            recognition_policy_for(Some(&cached), now, RecognitionMode::LivePlanned),
            RecognitionPolicy::Capture
        ));
    }

    #[test]
    fn north_station_branding_is_not_a_current_song_but_artist_tracks_remain() {
        let mut north = station();
        north.id = "the-north".into();
        north.name = "The North 103.3".into();
        let branding = icy_track_metadata(
            &north,
            "The North 103.3 FM. Independent. Intelligent. Diverse. Radio.",
        );
        assert!(is_station_branding_title(&north, &branding));
        let song = icy_track_metadata(&north, "Artist - Song");
        assert!(!is_station_branding_title(&north, &song));
        assert_eq!(song.artist, "Artist");
        assert_eq!(song.title, "Song");
    }

    #[test]
    fn history_deduplicates_only_adjacent_tracks_and_survives_store_reload() {
        let (_directory, store) = test_store();
        let track = |title: &str| RadioTrackMetadata {
            identifiers: None,
            station_id: "test-station".into(),
            artist: "Artist".into(),
            title: title.into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: "https://radio.example/listen".into(),
            observed_at: None,
            metadata_confidence: "reported".into(),
        };
        append_history(&store, "test-station", &track("A")).unwrap();
        append_history(&store, "test-station", &track("A")).unwrap();
        append_history(&store, "test-station", &track("B")).unwrap();
        append_history(&store, "test-station", &track("A")).unwrap();
        let history = read_history(&store, "test-station").unwrap();
        assert_eq!(
            history
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            ["A", "B", "A"]
        );
        assert!(history.iter().all(|item| item.observed_at.is_some()));
    }

    #[test]
    fn empty_or_invalid_metadata_never_enters_history() {
        let (_directory, store) = test_store();
        let mut track = RadioTrackMetadata {
            identifiers: None,
            station_id: "test-station".into(),
            artist: "Artist".into(),
            title: "  ".into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: "https://radio.example/listen".into(),
            observed_at: None,
            metadata_confidence: "reported".into(),
        };
        assert!(!valid_history_track(&track));
        track.title = "Real title".into();
        track.artist = "A".repeat(301);
        assert!(!valid_history_track(&track));
        assert!(read_history(&store, "test-station").unwrap().is_empty());
    }

    #[test]
    fn recognition_policy_reuses_fresh_match_and_cools_down_no_match_attempts() {
        let now = Instant::now();
        let recent_match = RecognitionState {
            attempted_at: now,
            live: false,
            in_flight: false,
            cached: Some((
                icy_track_metadata(&station(), "Artist - Song"),
                now + RECOGNITION_COOLDOWN,
            )),
        };
        assert!(matches!(
            recognition_policy_for(Some(&recent_match), now, RecognitionMode::Automatic),
            RecognitionPolicy::Cached(_)
        ));

        let no_match_attempt = RecognitionState {
            cached: None,
            ..recent_match.clone()
        };
        assert!(matches!(
            recognition_policy_for(Some(&no_match_attempt), now, RecognitionMode::Automatic),
            RecognitionPolicy::Skip(_)
        ));
        assert!(matches!(
            recognition_policy_for(
                Some(&no_match_attempt),
                now + RECOGNITION_COOLDOWN,
                RecognitionMode::Automatic,
            ),
            RecognitionPolicy::Capture
        ));

        let expired_match = RecognitionState {
            cached: Some((icy_track_metadata(&station(), "Artist - Old Song"), now)),
            ..recent_match
        };
        assert!(matches!(
            recognition_policy_for(
                Some(&expired_match),
                now + RECOGNITION_COOLDOWN,
                RecognitionMode::Automatic,
            ),
            RecognitionPolicy::Capture
        ));
    }

    #[test]
    fn a_planned_look_every_eight_seconds_never_makes_a_person_wait() {
        let now = Instant::now();
        let live = |ago| RecognitionState {
            attempted_at: now - Duration::from_secs(ago),
            live: true,
            in_flight: false,
            cached: None,
        };
        let allowed = |state: &RecognitionState, mode| {
            matches!(
                recognition_policy_for(Some(state), now, mode),
                RecognitionPolicy::Capture
            )
        };
        assert!(!allowed(&live(7), RecognitionMode::LivePlanned));
        assert!(allowed(&live(8), RecognitionMode::LivePlanned));
        assert!(allowed(&live(1), RecognitionMode::Manual));
    }

    #[test]
    fn recognition_policy_skips_overlapping_capture() {
        let now = Instant::now();
        let in_flight = RecognitionState {
            attempted_at: now,
            live: false,
            in_flight: true,
            cached: None,
        };
        assert!(matches!(
            recognition_policy_for(Some(&in_flight), now, RecognitionMode::Automatic),
            RecognitionPolicy::Skip(_)
        ));
    }

    #[test]
    fn songrec_identifiers_and_complete_fallback_credits_survive_saved_radio_track() {
        let station = station();
        let parsed = parse_songrec_output(&station, br#"{"track":{"title":"Nighttime in the Backyard","artists":[{"name":"Lucas Santtana"},{"name":"Arto Lindsay"}],"key":"12345","isrc":"BR-L6M-09-00003","hub":{"options":[{"actions":[{"uri":"https://music.apple.com/fr/album/sem-nostalgia/1677838121?i=1677838124"}]}]}}}"#.to_vec()).unwrap().unwrap();
        assert_eq!(parsed.artist, "Lucas Santtana, Arto Lindsay");
        let song = crate::radio::radio_song_track(&station, &parsed);
        assert_eq!(song.isrc.as_deref(), Some("BRL6M0900003"));
        assert_eq!(
            song.provenance["recognitionIdentifiers"]["shazamId"],
            "12345"
        );
        assert!(song.source_url.is_empty());
        let mut legacy = serde_json::to_value(&parsed).unwrap();
        legacy.as_object_mut().unwrap().remove("identifiers");
        assert!(serde_json::from_value::<RadioTrackMetadata>(legacy)
            .unwrap()
            .identifiers
            .is_none());
    }

    #[test]
    fn songrec_parser_accepts_mock_result_and_handles_no_match() {
        let station = station();
        let parsed = parse_songrec_output(
            &station,
            br#"{"track":{"title":"Song","subtitle":"Artist"}}"#.to_vec(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(parsed.artist, "Artist");
        assert_eq!(parsed.title, "Song");
        assert!(parsed.metadata_confidence.contains("SongRec"));
        assert!(parse_songrec_output(&station, Vec::new())
            .unwrap()
            .is_none());
        assert!(parse_songrec_output(&station, b"not-json".to_vec()).is_err());
    }

    #[test]
    fn songrec_parser_anchors_first_match_without_id_equality_only_at_negligible_finite_skew() {
        let station = station();
        let parse = |payload: &str| {
            parse_songrec_output_with_offset(&station, payload.as_bytes().to_vec()).unwrap()
        };
        let result = parse(
            r#"{"matches":[{"id":"opaque-match-id","offset":42.375,"timeskew":0.0009}],"track":{"key":"different-opaque-track-key","title":"Song","subtitle":"Artist"}}"#,
        )
        .unwrap();
        assert_eq!(result.metadata.title, "Song");
        assert_eq!(result.match_offset_seconds, Some(42.375));
        assert_eq!(result.match_time_skew, Some(0.0009));

        for payload in [
            // Missing skew cannot substantiate a synchronized clock.
            r#"{"matches":[{"id":"match","offset":42.375}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
            r#"{"matches":[{"id":"match","offset":42.375,"timeskew":0.0011}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
            r#"{"matches":[{"id":"match","offset":42.375,"timeskew":null}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
            r#"{"matches":[{"id":"match","offset":-0.1,"timeskew":0.0}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
            r#"{"matches":[{"id":"match","offset":86401.0,"timeskew":0.0}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
            r#"{"matches":[{"id":"match","offset":"42.3","timeskew":0.0}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
        ] {
            assert_eq!(parse(payload).unwrap().match_offset_seconds, None);
        }

        let zero_skew = parse(
            r#"{"matches":[{"id":"match","offset":42.375,"timeskew":0.0}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
        )
        .unwrap();
        assert_eq!(zero_skew.match_offset_seconds, Some(42.375));
        assert_eq!(zero_skew.match_time_skew, Some(0.0));

        let boundary_skew = parse(
            r#"{"matches":[{"id":"match","offset":42.375,"timeskew":0.001}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
        )
        .unwrap();
        assert_eq!(boundary_skew.match_offset_seconds, Some(42.375));
        assert_eq!(boundary_skew.match_time_skew, Some(0.001));

        let finite_large_skew = parse(
            r#"{"matches":[{"id":"match","offset":42.375,"timeskew":1.1}],"track":{"key":"track","title":"Song","subtitle":"Artist"}}"#,
        )
        .unwrap();
        assert_eq!(finite_large_skew.match_time_skew, Some(1.1));
        assert_eq!(finite_large_skew.match_offset_seconds, None);
        assert_eq!(finite_songrec_time_skew(f64::NAN), None);
        assert_eq!(finite_songrec_time_skew(f64::INFINITY), None);
        assert_eq!(finite_songrec_time_skew(f64::NEG_INFINITY), None);
        assert_eq!(bounded_songrec_match_offset(f64::NAN), None);
        assert_eq!(bounded_songrec_match_offset(f64::INFINITY), None);
    }

    #[tokio::test]
    async fn played_sample_policy_skips_capture_during_automatic_cooldown() {
        let mut station = station();
        station.id = format!("played-sample-test-{}", uuid::Uuid::new_v4());
        recognition_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                station.id.clone(),
                RecognitionState {
                    attempted_at: Instant::now(),
                    live: false,
                    in_flight: false,
                    cached: None,
                },
            );
        let captures = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let capture_count = captures.clone();
        let (_track, note) = recognize_played_sample_with_capture(&station, false, || async move {
            capture_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(std::path::PathBuf::from("unused.wav"))
        })
        .await
        .unwrap();
        assert!(note.unwrap().contains("tried recently"));
        assert_eq!(captures.load(std::sync::atomic::Ordering::SeqCst), 0);
        recognition_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&station.id);
    }

    #[tokio::test]
    async fn cancelled_played_sample_releases_station_singleflight() {
        let mut station = station();
        station.id = format!("played-sample-cancel-{}", uuid::Uuid::new_v4());
        let station_id = station.id.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            recognize_station_track_with(&station, RecognitionMode::Automatic, || async move {
                let _ = started_tx.send(());
                std::future::pending::<Result<Option<RadioTrackMetadata>, String>>().await
            })
            .await
        });
        started_rx.await.unwrap();
        assert!(
            recognition_states()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&station_id)
                .unwrap()
                .in_flight
        );
        task.abort();
        let _ = task.await;
        assert!(
            !recognition_states()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&station_id)
                .unwrap()
                .in_flight
        );
        recognition_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&station_id);
    }

    #[tokio::test]
    async fn manual_identification_ignores_cached_metadata_and_respects_cooldown_and_singleflight()
    {
        let mut station = station();
        station.id = format!("manual-test-{}", uuid::Uuid::new_v4());
        let now = Instant::now();
        let stale = RadioTrackMetadata {
            identifiers: None,
            station_id: station.id.clone(),
            artist: "Old artist".into(),
            title: "Old track".into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: station.source_url.clone(),
            observed_at: None,
            metadata_confidence: "stale cached result".into(),
        };
        recognition_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                station.id.clone(),
                RecognitionState {
                    attempted_at: now - RECOGNITION_COOLDOWN,
                    live: false,
                    in_flight: false,
                    cached: Some((stale, now + RECOGNITION_COOLDOWN)),
                },
            );

        let captures = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let capture_count = captures.clone();
        let fresh = RadioTrackMetadata {
            identifiers: None,
            station_id: station.id.clone(),
            artist: "Fresh artist".into(),
            title: "Fresh track".into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: station.source_url.clone(),
            observed_at: None,
            metadata_confidence: "mock SongRec result".into(),
        };
        let (identified, note) =
            recognize_station_track_with(&station, RecognitionMode::Manual, || async move {
                capture_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Some(fresh))
            })
            .await
            .unwrap();
        assert_eq!(identified.unwrap().title, "Fresh track");
        assert!(note.is_none());
        assert_eq!(captures.load(std::sync::atomic::Ordering::SeqCst), 1);

        let capture_count = captures.clone();
        let (suppressed, note) =
            recognize_station_track_with(&station, RecognitionMode::Manual, || async move {
                capture_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(None)
            })
            .await
            .unwrap();
        assert!(suppressed.is_none());
        assert!(note.unwrap().contains("cooldown"));
        assert_eq!(captures.load(std::sync::atomic::Ordering::SeqCst), 1);

        {
            let mut states = recognition_states()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let state = states.get_mut(&station.id).unwrap();
            state.in_flight = true;
            state.attempted_at = now - RECOGNITION_COOLDOWN;
        }
        let capture_count = captures.clone();
        let (suppressed, note) =
            recognize_station_track_with(&station, RecognitionMode::Manual, || async move {
                capture_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(None)
            })
            .await
            .unwrap();
        assert!(suppressed.is_none());
        assert!(note.unwrap().contains("already running"));
        assert_eq!(captures.load(std::sync::atomic::Ordering::SeqCst), 1);
        recognition_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&station.id);
    }

    #[tokio::test]
    #[ignore = "requires public The North 103.3 stream access"]
    async fn live_the_north_stream_accepts_bounded_icy_metadata_request() {
        let north = super::super::get_radio_stations()
            .into_iter()
            .find(|station| station.id == "the-north")
            .unwrap();
        let description = fetch_station_description("https://www.thenorth1033.org/")
            .await
            .unwrap();
        assert!(description.is_some());
        let result = fetch_icy_track(&north).await.unwrap();
        if let Some(track) = result {
            assert!(!track.title.trim().is_empty());
            assert!(track.title.chars().count() <= 300);
        }
    }

    #[tokio::test]
    #[ignore = "explicitly captures a short The North stream excerpt and queries installed SongRec"]
    async fn live_the_north_songrec_fallback_uses_only_the_stream_excerpt() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("radio-recognition.sqlite"))
                .unwrap();
        let north = super::super::get_radio_stations()
            .into_iter()
            .find(|station| station.id == "the-north")
            .unwrap();
        let (result, _) = recognize_station_track(&north, &store).await.unwrap();
        if let Some(track) = result {
            assert!(!track.artist.is_empty());
            assert!(!track.title.is_empty());
            assert!(track.metadata_confidence.contains("SongRec"));
        }
    }
}
