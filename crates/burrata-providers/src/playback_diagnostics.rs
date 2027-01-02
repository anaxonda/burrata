//! Bounded, opt-in playback diagnostics. Events contain only allowlisted
//! phases, safe correlations, categorical values, counters, and timings.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
};

pub const MAX_EVENTS: usize = 2_000;
const MAX_EVENT_BYTES: usize = 8 * 1024;

static ENABLED: AtomicBool = AtomicBool::new(false);
static EVENTS: OnceLock<Mutex<EventRing>> = OnceLock::new();

#[derive(Default)]
struct EventRing {
    events: VecDeque<PlaybackDiagnosticEvent>,
    dropped_events: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackDiagnosticEvent {
    pub resolution_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_operation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_seek_operation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webview_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_lookup_id: Option<String>,
    /// Which background job ran this resolution, when it was not foreground
    /// playback: `searchResult`, `radioSource`, `queueNext` or `webviewNext`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation_kind: Option<String>,
    pub at_unix_ms: i64,
    pub elapsed_ms: u64,
    pub phase: String,
    pub provider: String,
    pub details: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_cache: Option<burrata_store::storage::AnalysisCacheUsage>,
    pub enabled: bool,
    pub event_count: usize,
    pub max_events: usize,
    pub dropped_events: u64,
    #[serde(default)]
    pub native_event_count: usize,
    #[serde(default)]
    pub max_native_events: usize,
    #[serde(default)]
    pub dropped_native_events: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackDiagnosticsExport {
    pub schema_version: u32,
    pub status: DiagnosticsStatus,
    pub events: Vec<PlaybackDiagnosticEvent>,
    #[serde(default)]
    pub native_playback: Vec<NativePlaybackDiagnosticEvent>,
    #[serde(default)]
    pub native_coverage: Value,
}

fn ring() -> &'static Mutex<EventRing> {
    EVENTS.get_or_init(|| Mutex::new(EventRing::default()))
}

/// Separate bounded Native timeline: readiness is not EOF, and positions are
/// decoder/output observations, not proof of physical audible output.
const MAX_NATIVE_EVENTS: usize = 256;
const MAX_NATIVE_EVENT_BYTES: usize = 4096;
const NATIVE_PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
static NATIVE_EVENTS: OnceLock<Mutex<NativeEventRing>> = OnceLock::new();

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NativeDiagnosticMoment {
    Snapshot,
    Progress,
    CleanEof,
    PrematureEof,
    OutputEnded,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativePlaybackDiagnosticEvent {
    pub sequence: u64,
    pub at_unix_ms: i64,
    pub elapsed_ms: u64,
    pub moment: String,
    pub playback: Value,
}

#[derive(Default)]
struct NativeEventRing {
    events: VecDeque<NativePlaybackDiagnosticEvent>,
    dropped: u64,
    sequence: u64,
    started: Option<std::time::Instant>,
    last: Option<(String, std::time::Instant)>,
    epoch: u64,
}
fn native_ring() -> &'static Mutex<NativeEventRing> {
    NATIVE_EVENTS.get_or_init(|| Mutex::new(NativeEventRing::default()))
}
#[derive(Clone, Copy)]
struct NativeReservation {
    epoch: u64,
    sequence: u64,
    elapsed_ms: u64,
}
fn invalidate_native_projections(ring: &mut NativeEventRing) {
    ring.epoch = ring.epoch.wrapping_add(1);
    ring.last = None;
}
fn clear_native(ring: &mut NativeEventRing) {
    let epoch = ring.epoch.wrapping_add(1);
    *ring = NativeEventRing {
        epoch,
        ..NativeEventRing::default()
    };
}
fn native_admit(
    ring: &mut NativeEventRing,
    enabled: bool,
    snapshot: &Value,
    moment: NativeDiagnosticMoment,
    now: std::time::Instant,
) -> Option<NativeReservation> {
    if !enabled || snapshot["engine"] != "native" {
        return None;
    }
    // Fixed, bounded identity fields only; never serialize the full playback
    // snapshot on every position callback, particularly with recording disabled.
    let status = snapshot["status"]
        .as_str()
        .filter(|s| s.len() <= 16)
        .unwrap_or("unknown");
    let id = |value: &Value| {
        value
            .as_str()
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
            .map(|id| id.to_string())
    };
    let key = format!(
        "{:?}:{:?}:{:?}:{status}:{:?}:{:?}:{:?}:{:?}",
        snapshot["generation"].as_u64(),
        snapshot["seekSerial"].as_u64(),
        snapshot["queueRevision"].as_u64(),
        id(&snapshot["entryId"]),
        id(&snapshot["transition"]["fromEntryId"]),
        id(&snapshot["transition"]["toEntryId"]),
        snapshot["diagnostics"]["recoveryCount"].as_u64()
    );
    let terminal = matches!(
        moment,
        NativeDiagnosticMoment::CleanEof
            | NativeDiagnosticMoment::PrematureEof
            | NativeDiagnosticMoment::OutputEnded
    );
    if !terminal
        && ring.last.as_ref().is_some_and(|(previous, at)| {
            previous == &key && now.saturating_duration_since(*at) < NATIVE_PROGRESS_INTERVAL
        })
    {
        return None;
    }
    ring.sequence = ring.sequence.saturating_add(1);
    let start = *ring.started.get_or_insert(now);
    ring.last = Some((key, now));
    Some(NativeReservation {
        epoch: ring.epoch,
        sequence: ring.sequence,
        elapsed_ms: now
            .saturating_duration_since(start)
            .as_millis()
            .min(u64::MAX as u128) as u64,
    })
}
fn native_append(ring: &mut NativeEventRing, event: NativePlaybackDiagnosticEvent) {
    if serde_json::to_vec(&event).map_or(true, |bytes| bytes.len() > MAX_NATIVE_EVENT_BYTES) {
        ring.dropped = ring.dropped.saturating_add(1);
        return;
    }
    let index = ring
        .events
        .iter()
        .position(|stored| stored.sequence > event.sequence)
        .unwrap_or(ring.events.len());
    ring.events.insert(index, event);
    if ring.events.len() > MAX_NATIVE_EVENTS {
        ring.events.pop_front();
        ring.dropped = ring.dropped.saturating_add(1);
    }
}
fn native_publish(
    ring: &mut NativeEventRing,
    reservation: NativeReservation,
    event: NativePlaybackDiagnosticEvent,
) -> bool {
    if ring.epoch != reservation.epoch || event.sequence != reservation.sequence {
        return false;
    }
    native_append(ring, event);
    true
}
pub fn record_native_snapshot(snapshot: &Value, moment: NativeDiagnosticMoment) {
    if !is_enabled() {
        return;
    }
    let now = std::time::Instant::now();
    let Some(reservation) = native_ring()
        .lock()
        .ok()
        .and_then(|mut ring| native_admit(&mut ring, is_enabled(), snapshot, moment, now))
    else {
        return;
    };
    // Projection happens outside the ring lock, and never acquires playback or
    // watch locks. Export similarly releases each ring before reading playback.
    let playback =
        crate::playback_diagnostics_context::project(snapshot, crate::tools::target_triple());
    let moment = match moment {
        NativeDiagnosticMoment::Snapshot => "snapshot",
        NativeDiagnosticMoment::Progress => "progress",
        NativeDiagnosticMoment::CleanEof => "clean_eof",
        NativeDiagnosticMoment::PrematureEof => "premature_eof",
        NativeDiagnosticMoment::OutputEnded => "output_ended",
    };
    let event = NativePlaybackDiagnosticEvent {
        sequence: reservation.sequence,
        at_unix_ms: chrono::Utc::now().timestamp_millis(),
        elapsed_ms: reservation.elapsed_ms,
        moment: moment.into(),
        playback,
    };
    if let Ok(mut ring) = native_ring().lock() {
        if is_enabled() {
            native_publish(&mut ring, reservation, event);
        }
    }
}
fn native_export() -> (Vec<NativePlaybackDiagnosticEvent>, Value) {
    let (events, dropped) = native_ring()
        .lock()
        .map(|ring| {
            (
                ring.events.iter().cloned().collect::<Vec<_>>(),
                ring.dropped,
            )
        })
        .unwrap_or_default();
    let coverage = serde_json::json!({"eventCount":events.len(),"maxEvents":MAX_NATIVE_EVENTS,"droppedEvents":dropped,"progressIntervalMs":NATIVE_PROGRESS_INTERVAL.as_millis(),"positionMeaning":"nativeConsumedAudioProgress","cleanEofMeaning":"verifiedWholeRecordingOutputEnd","bufferingCounters":"lastBufferingObservationOnly","continuousPcmCounters":"not_collected","physicalAudio":"not_captured","rawPcmIncluded":false,"deviceIdentity":"not_collected","powerSleepWakeEvents":"not_collected"});
    (events, coverage)
}

/// Executed only on explicit export, in a blocking worker. Never include the
/// executable path or arbitrary OS errors. This identifies the on-disk image at
/// export time; reinstalling while the app runs should be avoided by the tester.
pub fn current_executable_fingerprint() -> Value {
    let Ok(path) = std::env::current_exe() else {
        return serde_json::json!({"status":"unavailable","reason":"not_readable"});
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return serde_json::json!({"status":"unavailable","reason":"not_readable"});
    };
    let before = file.metadata().ok();
    let result = fingerprint_reader(&mut file, 1_073_741_824);
    let after = file.metadata().ok();
    if let (Some(before), Some(after)) = (before, after) {
        if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
            return serde_json::json!({"status":"unavailable","reason":"changed_during_read"});
        }
    }
    match result {
        Ok((sha256, bytes)) => {
            serde_json::json!({"status":"collected","sha256":sha256,"bytes":bytes,"meaning":"onDiskExecutableAtExport"})
        }
        Err(reason) => serde_json::json!({"status":"unavailable","reason":reason}),
    }
}
fn fingerprint_reader(
    reader: &mut impl std::io::Read,
    limit: u64,
) -> Result<(String, u64), &'static str> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 65_536];
    loop {
        let count = reader.read(&mut buffer).map_err(|_| "not_readable")?;
        if count == 0 {
            break;
        }
        total = total.checked_add(count as u64).ok_or("too_large")?;
        if total > limit {
            return Err("too_large");
        }
        digest.update(&buffer[..count]);
    }
    Ok((format!("{:x}", digest.finalize()), total))
}

/// Keep only the numeric version, never arbitrary helper stdout suffixes.
pub fn numeric_helper_version(line: &str) -> Option<String> {
    line.split_whitespace().find_map(|word| {
        let raw = word.strip_prefix('v').unwrap_or(word);
        let numeric = raw
            .chars()
            .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
            .collect::<String>();
        let numeric = numeric.trim_end_matches('.');
        let parts = numeric.split('.').collect::<Vec<_>>();
        (numeric.len() <= 40
            && (2..=5).contains(&parts.len())
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.len() <= 12))
        .then(|| numeric.to_owned())
    })
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Release);
    if !enabled {
        // Invalidate projections admitted before disabling, without deleting
        // already-recorded evidence. Re-enabling admits the next observation.
        if let Ok(mut ring) = native_ring().lock() {
            invalidate_native_projections(&mut ring);
        }
    }
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub fn status() -> DiagnosticsStatus {
    let enabled = is_enabled();
    let (native_event_count, dropped_native_events) = native_ring()
        .lock()
        .map(|r| (r.events.len(), r.dropped))
        .unwrap_or_default();
    match ring().lock() {
        Ok(events) => DiagnosticsStatus {
            analysis_cache: None,
            native_event_count,
            max_native_events: MAX_NATIVE_EVENTS,
            dropped_native_events,
            enabled,
            event_count: events.events.len(),
            max_events: MAX_EVENTS,
            dropped_events: events.dropped_events,
        },
        Err(_) => DiagnosticsStatus {
            analysis_cache: None,
            native_event_count,
            max_native_events: MAX_NATIVE_EVENTS,
            dropped_native_events,
            enabled,
            event_count: 0,
            max_events: MAX_EVENTS,
            dropped_events: 0,
        },
    }
}

/// Clear the bounded in-memory report without changing the recording setting.
pub fn clear() -> DiagnosticsStatus {
    if let Ok(mut events) = ring().lock() {
        events.events.clear();
        events.dropped_events = 0;
    }
    if let Ok(mut native) = native_ring().lock() {
        clear_native(&mut native);
    }
    status()
}

pub fn export() -> PlaybackDiagnosticsExport {
    let enabled = is_enabled();
    let (native_playback, native_coverage) = native_export();
    let native_event_count = native_playback.len();
    let dropped_native_events = native_coverage["droppedEvents"].as_u64().unwrap_or(0);
    let (status, events) = match ring().lock() {
        Ok(events) => (
            DiagnosticsStatus {
                analysis_cache: None,
                native_event_count,
                max_native_events: MAX_NATIVE_EVENTS,
                dropped_native_events,
                enabled,
                event_count: events.events.len(),
                max_events: MAX_EVENTS,
                dropped_events: events.dropped_events,
            },
            events.events.iter().cloned().collect(),
        ),
        Err(_) => (
            DiagnosticsStatus {
                analysis_cache: None,
                native_event_count,
                max_native_events: MAX_NATIVE_EVENTS,
                dropped_native_events,
                enabled,
                event_count: 0,
                max_events: MAX_EVENTS,
                dropped_events: 0,
            },
            Vec::new(),
        ),
    };
    PlaybackDiagnosticsExport {
        native_playback,
        native_coverage,
        schema_version: 1,
        status,
        events,
    }
}

/// Record one SourceTrace payload after applying the same sanitizer used by
/// event construction. Disabled mode returns before parsing or allocating.
pub fn record_safe_event(payload: Value) {
    if !is_enabled() {
        return;
    }
    if let Ok(mut events) = ring().lock() {
        record_into(&mut events, true, payload);
    }
}

fn record_into(events: &mut EventRing, enabled: bool, payload: Value) {
    if !enabled {
        return;
    }
    let Some(event) = sanitize_event(payload) else {
        events.dropped_events = events.dropped_events.saturating_add(1);
        return;
    };
    if serde_json::to_vec(&event).map_or(true, |value| value.len() > MAX_EVENT_BYTES) {
        events.dropped_events = events.dropped_events.saturating_add(1);
        return;
    }
    let background = |event: &PlaybackDiagnosticEvent| {
        event
            .native_operation_id
            .as_deref()
            .is_some_and(|id| id.starts_with("preparation:"))
    };
    // Reserve most of the report for foreground activity. Background lookups
    // must not evict the failure the user is trying to diagnose.
    if background(&event)
        && events
            .events
            .iter()
            .filter(|event| background(event))
            .count()
            >= MAX_EVENTS / 4
    {
        if let Some(index) = events.events.iter().position(background) {
            events.events.remove(index);
        }
        events.dropped_events = events.dropped_events.saturating_add(1);
    } else if events.events.len() == MAX_EVENTS {
        if let Some(index) = events.events.iter().position(background) {
            events.events.remove(index);
        } else {
            events.events.pop_front();
        }
        events.dropped_events = events.dropped_events.saturating_add(1);
    }
    events.events.push_back(event);
}

/// Sanitize details at the SourceTrace boundary so environment trace output
/// and test sinks receive exactly the same safe shape as exported diagnostics.
pub fn sanitize_details(details: Value) -> Map<String, Value> {
    let Some(details) = details.as_object() else {
        return Map::new();
    };
    let mut safe = Map::new();
    for (key, value) in details {
        if safe.len() >= 48 {
            break;
        }
        let sanitized = if key == "counts" {
            sanitize_counts(value)
        } else {
            sanitize_detail_value(key, value, 0)
        };
        if let Some(value) = sanitized {
            safe.insert(key.clone(), value);
        }
    }
    safe
}

/// Export only reproducible public page identities, never stream URLs or queries.
pub fn public_source_page(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return None;
    }
    let host = url.host_str()?;
    if matches!(
        host,
        "youtube.com" | "www.youtube.com" | "music.youtube.com" | "youtu.be"
    ) {
        let id = if host == "youtu.be" {
            url.path().trim_start_matches('/').to_owned()
        } else if url.path() == "/watch" {
            url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned()
        } else {
            url.path().strip_prefix("/shorts/")?.to_owned()
        };
        if id.len() == 11
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Some(format!("https://www.youtube.com/watch?v={id}"));
        }
    } else if matches!(host, "soundcloud.com" | "www.soundcloud.com") {
        let parts = url.path().trim_matches('/').split('/').collect::<Vec<_>>();
        if parts.len() == 2
            && parts.iter().all(|p| {
                !p.is_empty()
                    && p.len() <= 200
                    && !p.starts_with("s-")
                    && p.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
            && !matches!(parts[0], "search" | "discover" | "you")
        {
            return Some(format!("https://soundcloud.com/{}/{}", parts[0], parts[1]));
        }
    }
    None
}

/// Closed vocabulary preserves diagnostic sentences and exception types while
/// removing arbitrary source text, URLs, paths, credentials and quoted values.
pub fn extractor_error_summary(raw: &str) -> String {
    const WORDS: &str = "error warning unable failed failure download downloading extract extraction extractor client id json api response request requested format available unavailable found not no invalid unsupported expected unexpected missing required key value type object string integer list dictionary none attribute index certificate verify verification ssl tls expired issuer local self signed connection connect timeout timed out reset refused remote host server name resolution temporary forbidden unauthorized authentication authorization login sign in bot confirm country region restricted subscription premium soundcloud youtube http https status code traceback most recent call last exception caused by during handling another occurred retry retries exhausted permission denied file directory module import runtime javascript challenge signature decipher token provider po gvs nsig cookie cookies account ffmpeg ffprobe keyerror typeerror valueerror indexerror attributeerror httperror urlerror sslerror certificateerror sslcertverificationerror extractorerror downloaderror runtimeerror importerror modulenotfounderror connectionerror timeouterror os system exit returned process terminated signal metadata audio video stream formats parsing parse result data empty malformed decode decoding too many requests rate limit geo restricted soundcloudgo urn policy transcodings protocol transcoding url progressive hls client_id";
    raw.split_whitespace()
        .take(512)
        .map(|word| {
            let clean = word
                .trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_ascii_lowercase();
            if !word.contains(['/', '=', '@', '\\'])
                && !clean.is_empty()
                && (WORDS.split_whitespace().any(|known| known == clean)
                    || clean.parse::<u16>().is_ok_and(|n| (100..=599).contains(&n)))
            {
                clean
            } else {
                "[redacted]".to_owned()
            }
        })
        .fold(Vec::<String>::new(), |mut words, word| {
            if word != "[redacted]" || words.last() != Some(&word) {
                words.push(word);
            }
            words
        })
        .join(" ")
        .chars()
        .take(2048)
        .collect()
}

/// Sanitize a provisional candidate title for diagnostic gate rows so future
/// diagnoses can inspect title mismatches without live lookups, while stripping
/// URLs, file paths, emails, query tokens, and control characters.
pub fn sanitize_candidate_title(raw: &str) -> Option<String> {
    const MAX_CHARS: usize = 160;
    let mut words: Vec<String> = Vec::new();
    for word in raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .take(64)
    {
        let lower = word.to_ascii_lowercase();
        let is_windows_drive = word.as_bytes().get(1) == Some(&b':')
            && word.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
        let sensitive = lower.contains("://")
            || lower.contains('@')
            || word.starts_with('/')
            || word.starts_with("~/")
            || word.contains('\\')
            || is_windows_drive
            || [
                "token=",
                "sig=",
                "key=",
                "secret=",
                "password=",
                "cookie=",
                "authorization=",
            ]
            .iter()
            .any(|marker| lower.contains(marker));
        let token = if sensitive { "[redacted]" } else { word };
        if token != "[redacted]" || words.last().map(String::as_str) != Some("[redacted]") {
            words.push(token.to_owned());
        }
    }
    let joined: String = words.join(" ").chars().take(MAX_CHARS).collect();
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn sanitize_detail_value(key: &str, value: &Value, depth: usize) -> Option<Value> {
    if depth > 2 {
        return None;
    }
    if matches!(key, "round" | "found") {
        return value
            .as_u64()
            .filter(|n| *n <= if key == "round" { 2 } else { 60 })
            .map(Value::from);
    }
    if key == "rows" {
        if let Some(rows) = value.as_array() {
            let safe_rows = rows
                .iter()
                .take(100)
                .filter_map(|row| sanitize_row(row, depth + 1))
                .collect::<Vec<_>>();
            return Some(Value::Array(safe_rows));
        }
        return value
            .as_number()
            .and_then(|number| bounded_number("rows", number))
            .map(Value::Number);
    }
    if bool_key(key) {
        return value.as_bool().map(Value::Bool);
    }
    if number_key(key) {
        let number = value.as_number()?;
        return bounded_number(key, number).map(Value::Number);
    }
    // Preserve the evaluator's actual decision, not just legacy matching hints.
    // Deserialize fixed enums/fields so diagnostic metadata cannot carry text,
    // credentials, or arbitrary nested provider data through these keys.
    if key == "sharedDimensions" {
        let dimensions: crate::recording_match::MatchDimensions =
            serde_json::from_value(value.clone()).ok()?;
        return serde_json::to_value(dimensions).ok();
    }
    if key == "terminalDetail" {
        use crate::playback_failure::{ProbeFailure, ONLY_PREVIEW, UNCONFIRMED_YOUTUBE};
        use crate::playback_sources::{PROOF_REQUIREMENTS, SOUNDCLOUD_DRM};
        let text = value.as_str()?;
        if text == ONLY_PREVIEW || text == SOUNDCLOUD_DRM || ProbeFailure::parse(text).is_some() {
            return Some(value.clone());
        }
        let reasons = text
            .strip_prefix(UNCONFIRMED_YOUTUBE)?
            .strip_prefix(". Missing ")?;
        let reasons = reasons
            .strip_suffix(SOUNDCLOUD_DRM)
            .and_then(|s| s.strip_suffix(' '))
            .unwrap_or(reasons);
        let mut labels = reasons.strip_suffix('.')?.split(", ");
        if text.len() <= 250 && labels.all(|label| PROOF_REQUIREMENTS.contains(&label)) {
            return Some(value.clone());
        }
        return None;
    }
    if key == "unmetProof" {
        let allowed = crate::playback_sources::PROOF_REQUIREMENTS;
        return Some(Value::Array(
            value
                .as_array()?
                .iter()
                .take(allowed.len())
                .filter(|v| v.as_str().is_some_and(|s| allowed.contains(&s)))
                .cloned()
                .collect(),
        ));
    }
    if key == "sharedReasons" {
        let reasons = value
            .as_array()?
            .iter()
            .take(32)
            .filter_map(|value| {
                serde_json::from_value::<crate::recording_match::MatchReason>(value.clone())
                    .ok()
                    .and_then(|reason| serde_json::to_value(reason).ok())
            })
            .collect();
        return Some(Value::Array(reasons));
    }
    if key == "sourcePageUrl" {
        return public_source_page(value.as_str()?).map(Value::String);
    }
    if key == "sanitizedCandidateTitle" && depth >= 2 {
        return sanitize_candidate_title(value.as_str()?).map(Value::String);
    }
    if key == "incompleteParsingSources" {
        let sources = value
            .as_array()?
            .iter()
            .take(16)
            .filter_map(|item| {
                let text = item.as_str()?.trim();
                ((text.starts_with("request:") || text.starts_with("candidate:"))
                    && text.len() <= 80
                    && text.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'_' | b'-')
                    }))
                .then(|| Value::String(text.to_owned()))
            })
            .collect::<Vec<_>>();
        return Some(Value::Array(sources));
    }
    if key == "extractorErrorSummary" {
        return Some(Value::String(extractor_error_summary(value.as_str()?)));
    }
    if key == "formatId" {
        let value = value.as_str()?;
        return ((!value.is_empty()
            && value.len() <= 4
            && value.bytes().all(|byte| byte.is_ascii_digit()))
            || ["hls_aac_96k", "hls_aac_160k", "http_mp3_128", "hls_mp3_128"].contains(&value))
        .then(|| Value::String(value.to_owned()));
    }
    if key == "sharedLookupId" {
        let value = value.as_str()?;
        return uuid::Uuid::parse_str(value)
            .ok()
            .map(|id| Value::String(id.to_string()));
    }
    if matches!(key, "sourceFingerprint" | "trackFingerprint") {
        let value = value.as_str()?;
        return is_hex_fingerprint(value).then(|| Value::String(value.to_ascii_lowercase()));
    }
    if let Some(allowed) = enum_values(key) {
        return value
            .as_str()
            .filter(|value| allowed.contains(value))
            .map(|value| Value::String(value.to_owned()));
    }
    if key == "candidateRows" {
        let rows = value.as_array()?;
        let safe_rows = rows
            .iter()
            .take(100)
            .filter_map(|row| sanitize_row(row, depth + 1))
            .collect::<Vec<_>>();
        return Some(Value::Array(safe_rows));
    }
    None
}

fn sanitize_counts(value: &Value) -> Option<Value> {
    const SAFE_COUNTERS: &[&str] = &[
        "candidateDurationMissingOrInvalid",
        "candidatesEvaluatedBeforeForegroundCap",
        "canonicalArtistPhrasePresentInCandidateTitle",
        "confidenceLow",
        "durationDeltaGt5s",
        "durationDeltaLe5s",
        "expectedDurationMissingOrInvalid",
        "monochromeCatalogTitleExact",
        "permissionRestricted",
        "requestedTitlePhrasePresentInCandidateTitle",
        "requestedVersionPresent",
        "requestedVersionTextPresentInCandidateTitle",
        "uploaderMatchesCanonicalArtistCredit",
        "uploaderMatchesVerifiedAliasCredit",
        "verifiedAliasArtistPhrasePresentInCandidateTitle",
        "versionConflictReasonFlagAsciiCaseInsensitive",
    ];
    let counts = value.as_object()?;
    let mut safe = Map::new();
    for (key, value) in counts {
        if !SAFE_COUNTERS.contains(&key.as_str()) {
            continue;
        }
        if let Some(number) = value.as_u64() {
            safe.insert(
                key.clone(),
                Value::Number(Number::from(number.min(1_000_000))),
            );
        }
    }
    Some(Value::Object(safe))
}

fn sanitize_row(value: &Value, depth: usize) -> Option<Value> {
    let row = value.as_object()?;
    let mut safe = Map::new();
    for (key, value) in row {
        if safe.len() >= 32 {
            break;
        }
        if let Some(value) = sanitize_detail_value(key, value, depth + 1) {
            safe.insert(key.clone(), value);
        }
    }
    Some(Value::Object(safe))
}

fn bool_key(key: &str) -> bool {
    matches!(
        key,
        "accepted"
            | "hasIsrc"
            | "replaced"
            | "needsCheck"
            | "cacheHit"
            | "requestSent"
            | "namesGiven"
            | "chosen"
            | "lossless"
            | "retryable"
            | "ok"
            | "cancelled"
            | "deadline"
            | "abandoned"
            | "selected"
            | "pinned"
            | "completed"
            | "rateLimited"
            | "joined"
            | "localSource"
            | "background"
            | "attempted"
            | "fingerprintAvailable"
            | "waitedForGate"
            | "lossless"
            | "candidateArtistMetadataPresent"
            | "resolvedArtistMetadataPresent"
            | "configuredRootMissing"
            | "budgetExhausted"
            | "repairCompleted"
            | "candidateTitleArtistCreditPresent"
            | "resolvedTitleArtistCreditPresent"
            | "missingDownload"
            | "structuredArtistMatches"
            | "uploaderMatches"
            | "resolvedIdentityMetadataUncertain"
            | "resolvedChannelIdPresent"
            | "candidateRowsTruncated"
            | "versionConflictFlag"
            | "truncatedTitleLead"
            | "requestedTitlePhrasePresent"
            | "catalogTitleExact"
            | "canonicalArtistPhrasePresent"
            | "verifiedAliasArtistPhrasePresent"
            | "recordingCanonicalMatch"
            | "recordingVerifiedAliasMatch"
            | "topicCanonicalMatch"
            | "topicVerifiedAliasMatch"
            | "provisionalCanonicalMatch"
            | "provisionalVerifiedAliasMatch"
            | "descriptiveDurationWithinFiveSeconds"
            | "requestedVersionPresent"
            | "descriptiveVersionTextPresentOrNotRequired"
            | "hasResults"
            | "providerIdMatches"
            | "resolvedTitlePresent"
            | "topicUploader"
            | "requestedVersion"
            | "reused"
            | "sameSearchRow"
            | "verifiedCreditSets"
            | "poTokenPresent"
            | "signaturePresent"
            | "nParameterPresent"
            | "ipParameterPresent"
            | "expiryPresent"
            | "refererPresent"
            | "originPresent"
            | "userAgentPresent"
            | "cookiesPresent"
            | "managedProviderInstalled"
            | "available"
            | "customHelper"
            | "cached"
            | "lookupAllowed"
            | "queryAdded"
            | "albumPositionVerified"
            | "playAnywayCandidate"
            | "playAnywayOffered"
    )
}

fn number_key(key: &str) -> bool {
    matches!(
        key,
        "streamExpirySecondsRemaining"
            | "ageMs"
            | "resolvedRejectionCount"
            | "searchNearMissCount"
            | "helperExitCode"
            | "elapsedMs"
            | "observedElapsedMs"
            | "phaseElapsedMs"
            | "durationMs"
            | "budgetMs"
            | "recoveryAttemptsUsed"
            | "attemptsUsed"
            | "attempt"
            | "attemptCount"
            | "count"
            | "classicalAliasCount"
            | "cacheHits"
            | "cacheMisses"
            | "waiterCount"
            | "flightWaiters"
            | "resultCount"
            | "rowCount"
            | "parsedCount"
            | "rejectedCount"
            | "observedElapsedMs"
            | "responseCount"
            | "rootsChecked"
            | "flaggedRoots"
            | "sampledCount"
            | "missingCount"
            | "scannedCount"
            | "repairedCount"
            | "fileTaggedCount"
            | "storedFallbackCount"
            | "fileCount"
            | "candidateCount"
            | "eligible"
            | "rejected"
            | "remainingQuerySlots"
            | "addressCount"
            | "status"
            | "httpStatus"
            | "expectedDelayMs"
            | "sharedExtractionAttemptsUsed"
            | "sharedExtractionAttemptsRemaining"
            | "sharedExtractionBudgetLimit"
            | "extractionAttemptsUsed"
            | "remainingMs"
            | "remainingBudgetMs"
            | "ordinal"
            | "candidateRowsLimit"
            | "firstOrdinal"
            | "totalCandidates"
            | "missingPerformerCount"
            | "extraPerformerCount"
            | "unresolvedAnnotationCount"
            | "webviewGeneration"
            | "index"
            | "redirectHop"
            | "metadataRequests"
            | "requests"
            | "bytes"
            | "queueMs"
            | "httpMs"
            | "lastStatus"
            | "windowSeconds"
            | "generation"
            | "runtimeMs"
            | "sampleRate"
            | "sampleRateHz"
            | "channels"
            | "bitDepth"
            | "bitrate"
            | "bitrateKbps"
            | "durationSeconds"
            | "candidateArtistSpellingsCount"
            | "catalogDuration"
            | "catalogDurationSeconds"
            | "candidateDurationSeconds"
            | "resolvedDuration"
            | "aliases"
            | "contentLength"
            | "expectedContentLength"
            | "rangeStart"
            | "rangeEnd"
            | "expiresInSeconds"
            | "queuedFrameCount"
            | "targetFrameCount"
            | "frameBytes"
            | "scorePermille"
    )
}

fn bounded_number(key: &str, number: &Number) -> Option<Number> {
    if key == "helperExitCode" {
        return number
            .as_i64()
            .filter(|code| (-1..=255).contains(code))
            .map(Number::from);
    }
    if matches!(key, "status" | "httpStatus" | "lastStatus") {
        return number
            .as_u64()
            .filter(|value| (100..=599).contains(value))
            .map(Number::from);
    }
    if key == "requests" {
        return number.as_u64().map(|value| Number::from(value.min(24)));
    }
    if let Some(value) = number.as_u64() {
        let limit = if matches!(key, "webviewGeneration" | "generation") {
            u64::MAX
        } else if matches!(
            key,
            "contentLength" | "expectedContentLength" | "rangeStart" | "rangeEnd"
        ) {
            20_000_000_000
        } else if matches!(key, "sampleRate" | "sampleRateHz") {
            384_000
        } else if key == "channels" {
            32
        } else if key == "bitDepth" {
            64
        } else if matches!(key, "bitrate" | "bitrateKbps") {
            10_000_000
        } else if key == "expiresInSeconds" {
            2_592_000
        } else if matches!(
            key,
            "durationSeconds"
                | "catalogDuration"
                | "resolvedDuration"
                | "catalogDurationSeconds"
                | "candidateDurationSeconds"
        ) {
            86_400
        } else if matches!(
            key,
            "elapsedMs"
                | "durationMs"
                | "budgetMs"
                | "queueMs"
                | "httpMs"
                | "observedElapsedMs"
                | "runtimeMs"
        ) {
            86_400_000
        } else {
            1_000_000
        };
        return Some(Number::from(value.min(limit)));
    }
    let value = number.as_f64()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let limit = match key {
        "windowSeconds"
        | "durationSeconds"
        | "catalogDuration"
        | "resolvedDuration"
        | "catalogDurationSeconds"
        | "candidateDurationSeconds"
        | "expiresInSeconds" => 86_400.0,
        "sampleRate" | "sampleRateHz" => 384_000.0,
        "channels" => 32.0,
        "bitDepth" => 64.0,
        "bitrate" | "bitrateKbps" => 10_000_000.0,
        "contentLength" | "expectedContentLength" | "rangeStart" | "rangeEnd" => 20_000_000_000.0,
        _ => 86_400_000.0,
    };
    Number::from_f64(value.min(limit))
}

fn enum_values(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "creditEvidenceOrigin" => {
            Some(&["fullExtractor", "candidateExtractor", "other", "missing"])
        }
        "classicalProofGate" => Some(&[
            "catalog_context",
            "source_context",
            "topic_channel",
            "release_day",
            "duration",
            "movement",
            "credits",
            "performers",
        ]),
        "urlClient" => Some(&["MWEB", "VISIONOS", "ANDROID", "WEB", "TVHTML5", "other"]),
        "youtubeClient" => Some(&["mweb", "visionos", "extractor_default", "not_youtube"]),
        "streamTransport" => Some(&["progressive", "hls", "other"]),
        "sourceHostClass" | "destinationHostClass" => Some(&[
            "youtube",
            "googlevideo",
            "account",
            "invalid",
            "soundcloud",
            "sndcdn",
            "monochrome",
            "bandcamp",
            "other",
        ]),
        "codec" => Some(&[
            "opus", "aac", "mp3", "flac", "vorbis", "alac", "pcm", "unknown",
        ]),
        "container" => Some(&[
            "webm", "m4a", "mp4", "flac", "mp3", "ogg", "wav", "aac", "m3u8", "mpegts", "unknown",
        ]),
        "source" => Some(&[
            "amazon",
            "tidal",
            "qobuz",
            "deezer",
            "spotify",
            "youtube",
            "apple",
            "bandcamp",
            "soundcloud",
            "monochrome",
            "direct",
            "cache",
            "network",
            "other",
            "unknown",
        ]),
        "cacheSource" => Some(&[
            "memory",
            "provider",
            "playback_candidate_search",
            "preview_audio",
            "unknown",
        ]),
        "runtime" => Some(&[
            "native",
            "webview",
            "extractor",
            "resolver",
            "direct",
            "other",
        ]),
        "extractorReason" => Some(&[
            "drm_protected",
            "tls_certificate",
            "helper_exception",
            "provider_response",
            "geo_restricted",
            "subscription_required",
            "provider_client",
            "helper_unpack_failed",
            "storage_unavailable",
            "unsupported_url",
            "cancelled",
            "timeout",
            "network",
            "rate_limited",
            "access_denied",
            "sign_in_verification",
            "private",
            "removed",
            "format_unavailable",
            "source_unavailable",
            "other",
        ]),
        "sourceAccessCause" => Some(&[
            "http_403",
            "bot_challenge",
            "po_token",
            "age_restricted",
            "unavailable",
            "other",
        ]),
        "failureCategory" => Some(&[
            "helper_exited",
            "helper_status_check_failed",
            "helper_missing",
            "helper_spawn_failed",
            "ping_timeout",
            "port_reservation_failed",
            "cancelled_or_deadline",
            "assets_unavailable",
            "other",
        ]),
        "category" => Some(&[
            "cancelled",
            "timeout",
            "network",
            "rate_limited",
            "source_access",
            "source_unavailable",
            "source_private",
            "source_deleted",
            "no_match",
            "recording_identity_mismatch",
            "unsupported_audio",
            "output",
            "storage",
            "parser",
            "unknown",
            "complete",
            "unavailable",
            "redirect",
            "decoder",
            "probe",
        ]),
        "role" | "probeRole" => Some(&["head", "tail"]),
        "fingerprintOutcome" => Some(&["confirmed", "different_recording", "no_match", "skipped"]),
        "fingerprintSkip" => Some(&[
            "ineligible",
            "no_key",
            "no_recording_identity",
            "unsupported_source",
            "no_fingerprint_tool",
            "budget",
            "excerpt",
            "fingerprint",
            "rate_limited",
            "transport",
            "invalid_response",
            "cancelled",
        ]),
        "crosswalkOutcome" => Some(&[
            "found",
            "cached",
            "not_found",
            "inconsistent",
            "skipped",
            "failed",
        ]),
        "releaseLookupOutcome" => Some(&[
            "found",
            "ineligible",
            "missing_release",
            "artist_conflict",
            "edition_conflict",
            "album_not_found",
            "album_request_failed",
            "missing_track",
            "track_conflict",
            "recording_unconfirmed",
            "recording_lookup_timeout",
            "timeout",
        ]),
        "deezerRecoveryOutcome" => Some(&[
            "explicit_source",
            "fallback_disabled",
            "ineligible_failure",
            "insufficient_time",
            "extraction_budget",
            "fingerprint_unavailable",
            "no_nomination",
            "nomination_not_ready",
            "candidate_excluded",
            "occurrence_unconfirmed",
            "occurrence_conflict",
            "nomination_lookup_timeout",
            "task_cancelled",
            "release_lookup_failed",
            "task_failed",
            "unverified",
            "verified",
        ]),
        "deezerOccurrenceCheck" => Some(&[
            "request_ineligible",
            "spotify_context_missing",
            "spotify_metadata_conflict",
            "spotify_runtime_conflict",
            "spotify_album_binding_conflict",
            "spotify_occurrence_missing",
            "spotify_occurrence_conflict",
            "request_album_missing",
            "musicbrainz_release_missing",
            "musicbrainz_release_shape_conflict",
            "musicbrainz_recording_not_unique",
            "musicbrainz_occurrence_conflict",
        ]),
        "releaseLookupOrigin" => Some(&["deezerNomination"]),
        "lastfmCatalogLeadOutcome" => Some(&[
            "used",
            "no_lead",
            "conflict",
            "unverified",
            "timeout",
            "not_sparse",
            "retry_failed",
            "insufficient_time",
        ]),
        "preparationKind" => Some(&["searchResult", "radioSource", "queueNext", "webviewNext"]),
        "refusalReason" => Some(&[
            "source", "rejected", "length", "version", "artist", "title", "isrc", "video",
        ]),
        "albumOutcome" => Some(&[
            "not_attempted",
            "unavailable",
            "paused",
            "pending",
            "failed",
            "no_match",
            "ambiguous",
            "refused",
            "matched",
        ]),
        "outcome" => Some(&[
            "malformed",
            "zero",
            "chosen",
            "debit_refused",
            "request_failed",
            "refused_before_open",
            "opened",
            "refused_after_extraction",
            "extraction_failed",
            "normal_won",
            "ai_won",
            "no_match",
            "success",
            "completed",
            "failed",
            "cancelled",
            "deadline",
            "abandoned",
            "aborted",
            "rate_limited",
            "http_error",
            "response_limit",
            "invalid_json",
            "unique_exact_name_profile",
            "no_exact_name_owner",
            "ambiguous",
            "no_verified_evidence",
            "no_eligible_alias",
            "temporarily_unavailable",
            "budget_exhausted",
            "unavailable",
        ]),
        "reason" => Some(&[
            "cdn_destination_changed",
            "source_access",
            "network",
            "representation_changed",
            "insufficient_time",
            "recovery_budget_exhausted",
            "ordinary_resolution_succeeded",
            "ineligible",
            "no_artist_identity_block",
            "catalog_duration_enriched",
            "implicit_first_candidate",
            "ordered_fallback_ineligible",
            "bandcamp_playback_disabled",
            "bandcamp_preferred",
            "insufficient_deadline",
            "pinned_source",
            "not_catalog_track",
            "unsupported_catalog_provider",
            "alias_discovery_disabled",
            "already_verified_credit_sets",
            "verified_source_or_locator",
            "distinct_semantic_versions",
            "source_binding_mismatch",
            "unsupported_or_unmatched",
            "negative_cache",
            "cached_extractor_metadata",
            "recent_direct_format_miss",
            "different_leading_row",
            "spotify_role_context_arrived",
            "lossless_disabled",
            "pinned_or_user_selected",
            "retry_after_failure",
            "own_provider_source",
            "insufficient_metadata",
            "service_unavailable",
            "already_attempted",
            "auth_unavailable",
            "auth_failed",
            "resolver_unauthorized",
            "resolver_forbidden",
            "resolver_verification_required",
            "resolver_rate_limited",
            "resolver_not_found",
            "resolver_http_error",
            "resolver_invalid_request",
            "resolver_invalid_auth",
            "resolver_transport_error",
            "resolver_response_too_large",
            "resolver_invalid_response",
            "match_missing_identity",
            "match_source_binding",
            "match_conflicting_isrc",
            "match_unsupported_resource",
            "match_rejected",
            "resource_unavailable",
            "cancelled",
            "deadline",
            "relay_failed",
            "no_catalog_match",
            "not_lossless",
            "session_missing",
            "session_rejected",
        ]),
        "preferredSource" => Some(&["youtube", "soundcloud", "monochrome", "bandcamp"]),
        "failedStage" => Some(&["identity", "direct", "combine"]),
        "decision" => Some(&["inspect"]),
        "sharedAction" => Some(&["inspect", "accept", "enrich", "reject"]),
        "sharedRelationship" => Some(&["exact", "probable", "alternative", "unresolved"]),
        "alternativeKind" => Some(&["release", "performance", "remix", "otherArtist"]),
        "proofStrength" => Some(&["metadataOnly", "recordingIdentifier", "audioFingerprint"]),
        "orderReason" => Some(&[
            "policy_exact_topic",
            "policy_exact",
            "policy_probable_topic",
            "policy_probable_verified",
            "policy_probable",
            "policy_inspect_version_conflict",
            "policy_inspect_runtime_conflict",
            "policy_inspect_topic",
            "policy_inspect",
            "policy_alternative",
            "provisional",
            "rejected",
        ]),
        "gate" => Some(&[
            "policy_exact",
            "policy_probable",
            "policy_inspect",
            "policy_alternative",
            "music_catalog_locator",
            "recording_canonical",
            "recording_verified_alias",
            "verified_artist_alias",
            "topic_canonical",
            "topic_verified_alias",
            "provisional_canonical",
            "provisional_verified_alias",
            "rejected",
        ]),
        "confidenceClass" => Some(&["high", "review", "low", "unknown"]),
        "permissionClass" => Some(&["restricted", "unknown", "allowed", "other"]),
        "providerClass" => Some(&["youtube", "soundcloud", "monochrome", "bandcamp", "other"]),
        "attemptPhase" => Some(&["search", "parser", "transport", "extraction", "other"]),
        "authority" => Some(&["musicbrainz", "discogs", "spotify", "other"]),
        "identity" => Some(&["complete", "incomplete"]),
        "scope" => Some(&[
            "candidatesEvaluatedBeforeForegroundCap",
            "exact_linked_release_lexical_alias",
        ]),
        "catalogProvider" => Some(&[
            "spotify",
            "musicbrainz",
            "discogs",
            "independentCatalog",
            "shazamAppleExact",
            "traxsourceSpotifyCompleteRelease",
        ]),
        "roleStage" => Some(&[
            "service",
            "request",
            "account_status",
            "exact_search",
            "catalog_identity",
            "search_account",
            "credits_operation",
            "credits_account",
            "credits_binding",
            "account_recheck",
            "retain_context",
        ]),
        "roleOutcome" => Some(&[
            "available",
            "service_missing",
            "service_unavailable",
            "request_rejected",
            "operation_failed",
            "invalid_result",
            "identity_mismatch",
            "account_mismatch",
            "binding_rejected",
        ]),
        "stage" => Some(&[
            "answer",
            "resolver",
            "extraction",
            "transport",
            "output",
            "storage",
            "unknown",
            "request",
            "visitor",
            "player",
            "parse",
            "stream",
            "before_lookup",
            "waiting_for_worker",
            "after_wait",
        ]),
        "errorClass" | "dnsErrorClass" | "probeErrorClass" => Some(&[
            "timeout",
            "connect",
            "malformed",
            "request",
            "body",
            "other",
        ]),
        "proofKind" => Some(&[
            "recording",
            "verified_extractor",
            "youtube_music_catalog",
            "explicit_source",
            "none",
        ]),
        "code" => Some(&[
            "CANCELLED",
            "CIPHER_REQUIRED",
            "FORMAT_DURATION_MISSING",
            "FORMAT_LENGTH_MISSING",
            "FORMAT_MISMATCH",
            "FORMAT_UNAVAILABLE",
            "HTTP_CLIENT_UNAVAILABLE",
            "INVALID_BUDGET",
            "INVALID_DECODER_DIAGNOSTICS",
            "INVALID_MEDIA_URL",
            "INVALID_PLAYBACK_HEADERS",
            "INVALID_PLAYBACK_REQUEST",
            "INVALID_RESPONSE",
            "LIVE_OR_UPCOMING_SOURCE",
            "MANIFEST_EXPIRED",
            "METADATA_MISMATCH",
            "METADATA_MISSING",
            "NETWORK_FAILED",
            "N_TRANSFORM_REQUIRED",
            "PLAYABILITY_REJECTED",
            "PLAYER_HTTP_ERROR",
            "PREVIEW_OR_TRUNCATED_FORMAT",
            "RECORDING_MISMATCH",
            "RESPONSE_TOO_LARGE",
            "TIMEOUT",
            "UNSUPPORTED_TRANSPORT",
            "VISITOR_CONTEXT_UNAVAILABLE",
            "auth_unavailable",
            "auth_failed",
            "resolver_unauthorized",
            "resolver_forbidden",
            "resolver_verification_required",
            "resolver_rate_limited",
            "resolver_not_found",
            "resolver_http_error",
            "resolver_invalid_request",
            "resolver_invalid_auth",
            "resolver_transport_error",
            "resolver_response_too_large",
            "resolver_invalid_response",
            "match_missing_identity",
            "match_source_binding",
            "match_conflicting_isrc",
            "match_unsupported_resource",
            "match_rejected",
            "resource_unavailable",
            "relay_failed",
        ]),
        _ => None,
    }
}

fn is_hex_fingerprint(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn sanitize_event(value: Value) -> Option<PlaybackDiagnosticEvent> {
    let value = value.as_object()?;
    let resolution_id = value.get("resolutionId")?.as_str()?;
    uuid::Uuid::parse_str(resolution_id).ok()?;
    let phase = value.get("phase")?.as_str()?;
    if !phase_is_allowed(phase) {
        return None;
    }
    let provider = match value.get("provider")?.as_str()? {
        "youtube" => "youtube",
        "soundcloud" => "soundcloud",
        "monochrome" => "monochrome",
        "bandcamp" => "bandcamp",
        "musicbrainz" => "musicbrainz",
        "spotify" => "spotify",
        "deezer" => "deezer",
        _ => "other",
    };
    let token = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .filter(|id| safe_token(id))
            .map(str::to_owned)
    };
    Some(PlaybackDiagnosticEvent {
        resolution_id: resolution_id.to_owned(),
        native_operation_id: token("nativeOperationId"),
        native_seek_operation_id: token("nativeSeekOperationId"),
        webview_generation: value.get("webviewGeneration").and_then(Value::as_u64),
        shared_lookup_id: token("sharedLookupId"),
        preparation_kind: token("nativeOperationId")
            .as_deref()
            .and_then(preparation_kind)
            .map(str::to_owned),
        at_unix_ms: value.get("atUnixMs")?.as_i64()?,
        elapsed_ms: value.get("elapsedMs")?.as_u64()?.min(86_400_000),
        phase: phase.to_owned(),
        provider: provider.to_owned(),
        details: sanitize_details(value.get("details").cloned().unwrap_or(Value::Null)),
    })
}

fn safe_token(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok()
        || value
            .strip_prefix("native-")
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        || value.strip_prefix("retry-").is_some_and(|generation| {
            !generation.is_empty()
                && generation.len() <= 20
                && generation.bytes().all(|byte| byte.is_ascii_digit())
        })
        || value.strip_prefix("preparation:").is_some_and(|id| {
            let id = ["search-result:", "radio-source:", "webview:"]
                .iter()
                .find_map(|kind| id.strip_prefix(kind))
                .unwrap_or(id);
            uuid::Uuid::parse_str(id).is_ok()
        })
}

/// The background job behind a `preparation:` operation ID.
pub fn preparation_kind(operation_id: &str) -> Option<&'static str> {
    let id = operation_id.strip_prefix("preparation:")?;
    Some(if id.starts_with("search-result:") {
        "searchResult"
    } else if id.starts_with("radio-source:") {
        "radioSource"
    } else if id.starts_with("webview:") {
        "webviewNext"
    } else {
        "queueNext"
    })
}

pub fn phase_is_allowed(value: &str) -> bool {
    matches!(
        value,
        "resolution_start"
            | "album_wait"
            | "album_lookup_complete"
            | "album_fallback"
            | "ai_match_answer"
            | "ai_match_result"
            | "ai_match_open"
            | "ai_match_remembered"
            | "provider_skipped"
            | "audio_fingerprint_verification"
            | "musicbrainz_release_lookup"
            | "user_chosen_source"
            | "search_result_prepared_source"
            | "play_anyway_offer"
            | "other_version"
            | "youtube_music_album_position"
            | "isrc_crosswalk_lookup_end"
            | "deezer_release_recovery"
            | "deezer_occurrence_check"
            | "lastfm_catalog_lead"
            | "isrc_release_lookup"
            | "isrc_release_verification"
            | "spotify_track_role_context"
            | "other"
            | "verified_source_transport_recovery_skipped"
            | "resolution_end"
            | "startup_end"
            | "source_context"
            | "stream_context"
            | "playback_candidate_search_cache_miss"
            | "playback_candidate_search_cache_hit"
            | "playback_candidate_search_cache_waited_hit"
            | "preview_audio_cache_hit"
            | "preview_audio_cache_miss"
            | "preview_audio_lookup_start"
            | "preview_audio_lookup_join"
            | "preview_audio_lookup_cancelled"
            | "preview_audio_lookup_end"
            | "preview_audio_profile_cooldown"
            | "settings_read_start"
            | "settings_read_end"
            | "identifier_lookup_end"
            | "catalog_request_refresh_start"
            | "catalog_request_refresh_end"
            | "catalog_request_refresh"
            | "catalog_duration_lookup_start"
            | "catalog_duration_lookup_end"
            | "classical_disc_lookup_end"
            | "classical_source_proof_rejected"
            | "alias_lexical_preflight_start"
            | "alias_lexical_preflight_end"
            | "bandcamp_fallback_start"
            | "bandcamp_fallback_end"
            | "bandcamp_linked_album_lookahead_start"
            | "bandcamp_linked_album_lookup_end"
            | "canonical_search_warmup_end"
            | "catalog_alias_preparation_end"
            | "catalog_alias_preparation_skipped"
            | "alias_lookup_skipped"
            | "alias_candidate_recheck"
            | "alias_cache_lookup_end"
            | "alias_discovery_start"
            | "alias_discovery_work"
            | "alias_discovery_end"
            | "alias_lookup_start"
            | "alias_lookup_end"
            | "alias_metadata_request_end"
            | "artist_alias_hydration"
            | "alias_search_start"
            | "provider_start"
            | "provider_attempt"
            | "playback_provider_search_page"
            | "provider_cooldown"
            | "monochrome_resolver_end"
            | "monochrome_attempt"
            | "muxed_format_replaced"
            | "monochrome_skipped"
            | "monochrome_client_setup_start"
            | "monochrome_client_setup_end"
            | "monochrome_probe_start"
            | "monochrome_probe_end"
            | "mapping_resolve_start"
            | "mapping_resolve_end"
            | "mapping_identity_check"
            | "search_start"
            | "search_end"
            | "candidate_gate"
            | "candidate_gate_ambiguous_versions"
            | "candidate_gate_evidence"
            | "candidate_gate_evidence_rows"
            | "early_candidate_batch"
            | "early_candidate_final_rank"
            | "early_candidate_verification_start"
            | "early_candidate_verification_end"
            | "direct_youtube_start"
            | "direct_youtube_skipped"
            | "direct_youtube_failure"
            | "direct_youtube_end"
            | "mapped_direct_youtube_start"
            | "split_extraction_start"
            | "split_extraction_end"
            | "split_extraction_skipped"
            | "split_extraction_speculative_start"
            | "split_extraction_speculative_discarded"
            | "split_extraction_role_wait"
            | "identity_extraction_start"
            | "identity_extraction_end"
            | "candidate_gate_rescored"
            | "mapped_direct_youtube_failure"
            | "mapped_direct_youtube_end"
            | "extract_and_validate_start"
            | "extract_and_validate_end"
            | "extraction_start"
            | "extraction_end"
            | "provider_prepare_start"
            | "provider_prepare_end"
            | "provider_helper_ready_end"
            | "local_asset_preflight_start"
            | "local_asset_preflight_end"
            | "recorded_acquisition_start"
            | "recorded_acquisition_end"
            | "startup_watchdog_expired"
            | "startup_source_rescue"
            | "soundcloud_credit_evidence"
            | "full_identity_check"
            | "exact_selection_length_mismatch"
            | "library_root_self_check"
            | "library_soulseek_metadata_repair"
            | "resolved_recording_assessment"
            | "truncated_title_resolved_from_track"
            | "dns_source_start"
            | "dns_source_end"
            | "dns_stream_start"
            | "dns_stream_end"
            | "stream_probe_recheck"
            | "stream_probe_start"
            | "stream_probe_end"
            | "stream_probe_retry_wait"
            | "stream_probe_body_end"
            | "stream_probe_response"
            | "stream_redirect"
            | "decoder_start"
            | "decoder_end"
            | "prepared_alternate_metadata_reused"
            | "prepared_alternate_validation_start"
            | "verified_source_transport_recovery_start"
            | "verified_source_transport_recovery_end"
            | "native_buffered_read_error"
            | "native_buffered_refresh_end"
            | "recovery_start"
            | "recovery_end"
            | "next_preparation_start"
            | "next_preparation_end"
            | "next_preparation_policy"
            | "next_preparation_queued"
            | "next_preparation_discovery_end"
            | "next_preparation_identity_end"
            | "next_preparation_resolve_start"
            | "next_preparation_resolve_end"
            | "next_preparation_adopted"
            | "bandcamp_reference_verification_end"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(index: usize) -> Value {
        let operation_id = format!("native-{}", uuid::Uuid::new_v4());
        json!({
            "resolutionId":uuid::Uuid::new_v4().to_string(),
            "nativeOperationId":operation_id,
            "atUnixMs":1_800_000_000_000i64,
            "elapsedMs":index as u64,
            "phase":"stream_probe_end",
            "provider":"youtube",
            "details":{"role":"head","status":302,"ok":false}
        })
    }

    #[test]
    fn monochrome_attempt_details_survive_sanitizing() {
        let details = sanitize_details(serde_json::json!({
            "ok":false,"reason":"auth_unavailable","needsCheck":true,"hasIsrc":true,
            "preferredSource":"youtube","jwt":"secret"}));
        assert_eq!(details["reason"], "auth_unavailable");
        assert_eq!(details["needsCheck"], true);
        assert_eq!(details["hasIsrc"], true);
        assert_eq!(details["preferredSource"], "youtube");
        assert!(details.get("jwt").is_none());
    }

    #[test]
    fn public_source_pages_strip_secrets_and_reject_streams() {
        assert_eq!(
            public_source_page("https://youtu.be/abcdefghijk?token=secret#private").as_deref(),
            Some("https://www.youtube.com/watch?v=abcdefghijk")
        );
        assert_eq!(
            public_source_page("https://soundcloud.com/artist/recording?secret_token=secret")
                .as_deref(),
            Some("https://soundcloud.com/artist/recording")
        );
        for raw in [
            "https://r1.googlevideo.com/videoplayback?sig=secret",
            "https://soundcloud.com/a/b/s-secret",
            "https://user:pass@youtube.com/watch?v=abcdefghijk",
            "https://youtube.com.evil/watch?v=abcdefghijk",
        ] {
            assert!(public_source_page(raw).is_none());
        }
    }

    #[test]
    fn extractor_summary_retains_exception_type_but_excludes_arbitrary_values() {
        let raw = "ERROR: Traceback (most recent call last): KeyError: 'secret' token=canary https://private.invalid/?sig=canary /Users/canary/file.py HTTP Error 403 forbidden";
        let safe = sanitize_details(
            json!({"extractorErrorSummary":raw,"sourcePageUrl":"https://youtube.com/watch?v=abcdefghijk&token=canary"}),
        );
        let encoded = serde_json::to_string(&safe).unwrap();
        assert!(encoded.contains("keyerror"));
        assert!(encoded.contains("403"));
        for secret in ["canary", "private.invalid", "Users", "secret"] {
            assert!(!encoded.contains(secret));
        }
        assert_eq!(
            safe["extractorErrorSummary"],
            extractor_error_summary(safe["extractorErrorSummary"].as_str().unwrap())
        );
    }

    #[test]
    fn sanitizer_removes_urls_titles_errors_and_nested_secret_canaries() {
        let mut payload = event(1);
        payload["details"] = json!({
            "status":302,
            "ok":false,
            "url":"https://cdn.example/private?token=do-not-export",
            "title":"secret song title",
            "error":"raw extractor stderr private-token",
            "nested":{"authorization":"Bearer very-secret"},
            "candidateRows":[{
                "ordinal":1,"accepted":true,"gate":"recording_canonical",
                "candidateTitle":"secret song title","confidenceClass":"high"
            }]
        });
        let sanitized = sanitize_event(payload).unwrap();
        let encoded = serde_json::to_string(&sanitized).unwrap();
        for secret in [
            "https://",
            "do-not-export",
            "secret song title",
            "extractor stderr",
            "very-secret",
            "candidateTitle",
        ] {
            assert!(!encoded.contains(secret), "leaked {secret}: {encoded}");
        }
        assert_eq!(sanitized.details["status"], 302);
        assert_eq!(
            sanitized.details["candidateRows"][0]["gate"],
            "recording_canonical"
        );
    }

    #[test]
    fn sanitizer_retains_safe_identity_evidence_and_drops_private_text() {
        let details = sanitize_details(json!({
            "providerIdMatches":true,
            "resolvedTitlePresent":false,
            "topicUploader":true,
            "requestedVersion":false,
            "reused":true,
            "sameSearchRow":false,
            "verifiedCreditSets":true,
            "catalogDuration":214.0,
            "resolvedDuration":218.5,
            "aliases":12,
            "title":"private title",
            "artist":"private artist",
            "url":"https://cdn.example/signed?token=private-token",
            "error":"private raw error"
        }));

        assert_eq!(details["providerIdMatches"], true);
        assert_eq!(details["resolvedTitlePresent"], false);
        assert_eq!(details["topicUploader"], true);
        assert_eq!(details["requestedVersion"], false);
        assert_eq!(details["reused"], true);
        assert_eq!(details["sameSearchRow"], false);
        assert_eq!(details["verifiedCreditSets"], true);
        assert_eq!(details["catalogDuration"], 214.0);
        assert_eq!(details["resolvedDuration"], 218.5);
        assert_eq!(details["aliases"], 12);

        let encoded = serde_json::to_string(&details).unwrap();
        for secret in [
            "private title",
            "private artist",
            "https://",
            "private-token",
            "private raw error",
        ] {
            assert!(!encoded.contains(secret), "leaked {secret}: {encoded}");
        }
    }

    #[test]
    fn catalog_alias_skip_and_identity_field_diagnostics_are_fixed_and_private() {
        let mut skipped = event(4);
        skipped["phase"] = json!("catalog_alias_preparation_skipped");
        skipped["provider"] = json!("catalog");
        skipped["details"] = json!({
            "reason":"already_verified_credit_sets",
            "sourceUrl":"https://private.example/release?token=secret",
            "artist":"private performer"
        });
        let safe_skip = sanitize_event(skipped).expect("safe skip event is retained");
        assert_eq!(safe_skip.details["reason"], "already_verified_credit_sets");
        assert_eq!(safe_skip.details.len(), 1);

        for reason in [
            "catalog_duration_enriched",
            "implicit_first_candidate",
            "bandcamp_preferred",
            "insufficient_deadline",
            "pinned_source",
            "not_catalog_track",
            "unsupported_catalog_provider",
            "alias_discovery_disabled",
            "already_verified_credit_sets",
            "verified_source_or_locator",
        ] {
            assert_eq!(sanitize_details(json!({"reason":reason}))["reason"], reason);
        }
        assert!(sanitize_details(json!({"reason":"private failure text"}))
            .get("reason")
            .is_none());

        let safe_identity = sanitize_details(json!({
            "candidateArtistMetadataPresent":false,
            "resolvedArtistMetadataPresent":true,
            "candidateTitleArtistCreditPresent":false,
            "resolvedTitleArtistCreditPresent":true,
            "candidateArtistSpellingsCount":3,
            "resolvedIdentityMetadataUncertain":false,
            "resolvedChannelIdPresent":true,
            "candidateArtist":"private performer",
            "resolvedArtist":"private performer",
            "url":"https://cdn.example/signed?token=secret"
        }));
        assert_eq!(safe_identity["candidateArtistMetadataPresent"], false);
        assert_eq!(safe_identity["resolvedArtistMetadataPresent"], true);
        assert_eq!(safe_identity["candidateTitleArtistCreditPresent"], false);
        assert_eq!(safe_identity["resolvedTitleArtistCreditPresent"], true);
        assert_eq!(safe_identity["candidateArtistSpellingsCount"], 3);
        assert_eq!(safe_identity["resolvedIdentityMetadataUncertain"], false);
        assert_eq!(safe_identity["resolvedChannelIdPresent"], true);
        assert_eq!(safe_identity.len(), 7);
        let encoded = serde_json::to_string(&safe_identity).unwrap();
        assert!(!encoded.contains("private performer"));
        assert!(!encoded.contains("https://"));
        assert!(!encoded.contains("secret"));
    }

    #[test]
    fn sanitizer_bounds_identity_durations_and_alias_count() {
        let details = sanitize_details(json!({
            "catalogDuration":100_000.0,
            "resolvedDuration":-1.0,
            "aliases":u64::MAX
        }));

        assert_eq!(details["catalogDuration"], 86_400.0);
        assert!(details.get("resolvedDuration").is_none());
        assert_eq!(details["aliases"], 1_000_000);
    }

    #[test]
    fn ring_is_bounded_and_disable_stops_new_events() {
        let mut events = EventRing::default();
        for index in 0..=MAX_EVENTS {
            record_into(&mut events, true, event(index));
        }
        assert_eq!(events.events.len(), MAX_EVENTS);
        assert_eq!(events.dropped_events, 1);
        record_into(&mut events, false, event(MAX_EVENTS + 1));
        assert_eq!(events.events.len(), MAX_EVENTS);
    }

    #[test]
    fn search_result_preparation_is_kept_and_labelled() {
        let mut payload = event(0);
        payload["nativeOperationId"] = json!(format!(
            "preparation:search-result:{}",
            uuid::Uuid::new_v4()
        ));
        payload["details"] = json!({"preparationKind":"searchResult","ageMs":1200,"freeText":"x"});
        let sanitized = sanitize_event(payload).unwrap();
        assert!(sanitized
            .native_operation_id
            .as_deref()
            .unwrap()
            .starts_with("preparation:search-result:"));
        assert_eq!(sanitized.preparation_kind.as_deref(), Some("searchResult"));
        assert_eq!(sanitized.details["preparationKind"], "searchResult");
        assert_eq!(sanitized.details["ageMs"], 1200);
        assert!(sanitized.details.get("freeText").is_none());
        let foreground = sanitize_event(event(1)).unwrap();
        assert!(foreground.preparation_kind.is_none());
        let mut forged = event(2);
        forged["nativeOperationId"] = json!("preparation:search-result:not-a-uuid");
        assert!(sanitize_event(forged)
            .unwrap()
            .native_operation_id
            .is_none());
    }

    #[test]
    fn background_preparation_cannot_crowd_out_foreground_failure() {
        let mut events = EventRing::default();
        let foreground = event(0);
        let foreground_id = foreground["resolutionId"].clone();
        record_into(&mut events, true, foreground);
        for index in 0..MAX_EVENTS * 2 {
            let mut payload = event(index);
            payload["nativeOperationId"] = json!(format!("preparation:{}", uuid::Uuid::new_v4()));
            record_into(&mut events, true, payload);
        }
        assert!(events
            .events
            .iter()
            .any(|event| event.resolution_id == foreground_id.as_str().unwrap()));
        assert!(events.events.len() <= MAX_EVENTS / 4 + 1);
        assert!(events.dropped_events > 0);
    }

    #[test]
    fn disabled_recording_returns_before_retaining_events() {
        let mut events = EventRing::default();
        record_into(&mut events, false, event(1));
        assert!(events.events.is_empty());
        assert_eq!(events.dropped_events, 0);
    }

    #[test]
    fn unsafe_phase_and_correlations_are_not_exported() {
        let mut payload = event(2);
        payload["phase"] = json!("https://private.example/?token=secret");
        assert!(sanitize_event(payload).is_none());

        let mut payload = event(3);
        payload["nativeOperationId"] = json!("https://private.example/?token=secret");
        let sanitized = sanitize_event(payload).unwrap();
        assert_eq!(sanitized.native_operation_id, None);
        assert!(!serde_json::to_string(&sanitized)
            .unwrap()
            .contains("private.example"));
    }

    #[test]
    fn comparison_fields_keep_only_valid_fingerprints_and_host_classes() {
        let mut payload = event(4);
        payload["details"] = json!({
            "sourceFingerprint":"a".repeat(64),
            "trackFingerprint":"not-a-hash",
            "sourceHostClass":"googlevideo",
            "destinationHostClass":"cdn.private.example",
            "redirectHop":2,
            "status":302,
            "category":"source_access"
        });
        let sanitized = sanitize_event(payload).unwrap();
        assert_eq!(sanitized.details["sourceFingerprint"], "a".repeat(64));
        assert!(sanitized.details.get("trackFingerprint").is_none());
        assert_eq!(sanitized.details["sourceHostClass"], "googlevideo");
        assert!(sanitized.details.get("destinationHostClass").is_none());
        assert_eq!(sanitized.details["redirectHop"], 2);
        assert_eq!(sanitized.details["status"], 302);
        assert_eq!(sanitized.details["category"], "source_access");
    }

    #[test]
    fn candidate_identity_evidence_retains_only_public_links_and_fixed_proof_kinds() {
        let safe = sanitize_details(json!({
            "proofKind":"verified_extractor",
            "catalogProvider":"shazamAppleExact",
            "appleTrackId":"private catalog locator",
            "candidateRows":[{
                "catalogDurationSeconds":120.093,
                "candidateDurationSeconds":240,
                "sourcePageUrl":"https://youtube.com/watch?v=abcdefghijk&token=secret",
                "title":"private title"
            }]
        }));
        assert_eq!(safe["proofKind"], "verified_extractor");
        assert_eq!(safe["catalogProvider"], "shazamAppleExact");
        assert!(safe.get("appleTrackId").is_none());
        assert_eq!(
            sanitize_details(json!({"catalogProvider":"independentCatalog"}))["catalogProvider"],
            "independentCatalog"
        );
        assert!(sanitize_details(
            json!({"catalogProvider":"https://private.invalid/?token=secret"})
        )
        .get("catalogProvider")
        .is_none());
        assert_eq!(safe["candidateRows"][0]["catalogDurationSeconds"], 120.093);
        assert_eq!(safe["candidateRows"][0]["candidateDurationSeconds"], 240);
        assert_eq!(
            safe["candidateRows"][0]["sourcePageUrl"],
            "https://www.youtube.com/watch?v=abcdefghijk"
        );
        let encoded = serde_json::to_string(&safe).unwrap();
        assert!(!encoded.contains("secret") && !encoded.contains("private title"));
        assert!(sanitize_details(json!({"proofKind":"private title"}))
            .get("proofKind")
            .is_none());
    }

    #[test]
    fn shared_matching_diagnostics_keep_decisions_but_never_free_text() {
        let safe = sanitize_details(json!({"rows":[{
            "gate":"policy_inspect", "orderReason":"policy_inspect_runtime_conflict", "sharedAction":"inspect",
            "sharedRelationship":"unresolved",
            "sharedReasons":["artistConflict","extractorNeedsInspection","private token=secret"],
            "sharedDimensions":{"title":"agree","artists":"unknown","guests":"agree",
                "version":"agree","runtime":"agree","isrc":"unknown","work":"unknown",
                "extra":"private token=secret"},
            "title":"private track title"
        }]}));
        let row = &safe["rows"][0];
        assert_eq!(row["gate"], "policy_inspect");
        assert_eq!(row["orderReason"], "policy_inspect_runtime_conflict");
        assert_eq!(row["sharedAction"], "inspect");
        assert_eq!(row["sharedRelationship"], "unresolved");
        assert_eq!(
            row["sharedReasons"],
            json!(["artistConflict", "extractorNeedsInspection"])
        );
        assert_eq!(row["sharedDimensions"]["artists"], "unknown");
        assert!(!serde_json::to_string(&safe).unwrap().contains("private"));
        let unsafe_value = sanitize_details(json!({"sharedDimensions":{
            "title":"private", "artists":"unknown", "guests":"agree", "version":"agree",
            "runtime":"agree", "isrc":"unknown", "work":"unknown"},
            "sharedAction":"token=secret", "sharedRelationship":"private"}));
        assert!(unsafe_value.is_empty());
    }

    #[test]
    fn candidate_gate_details_keep_bounded_counts_and_sanitized_rows() {
        let dimensions = json!({
            "title":"agree", "artists":"unknown", "guests":"agree",
            "version":"unknown", "runtime":"agree", "isrc":"unknown", "work":"unknown"
        });
        let details = sanitize_details(json!({
            "counts": {
                "candidatesEvaluatedBeforeForegroundCap":2,
                "requestedTitlePhrasePresentInCandidateTitle":1,
                "candidateTitle":"private title"
            },
            "rows":[{
                "ordinal":1,
                "providerClass":"youtube",
                "catalogDurationSeconds":200.0,
                "candidateDurationSeconds":201.0,
                "gate":"policy_inspect",
                "accepted":false,
                "sharedAction":"inspect",
                "sharedRelationship":"unresolved",
                "sharedReasons":["extractorNeedsInspection"],
                "sharedDimensions":dimensions,
                "sanitizedCandidateTitle":"Uxía & Javier Ruibal https://cdn.example/private?token=secret /Users/alice/song.flac\nsecret=abc",
                "title":"private candidate title",
                "artist":"private candidate artist",
                "url":"https://cdn.example/private?token=secret"
            }],
            "candidateRowsLimit":200,
            "candidateRowsTruncated":false,
            "firstOrdinal":1,
            "totalCandidates":2
        }));
        assert_eq!(
            details["counts"]["candidatesEvaluatedBeforeForegroundCap"],
            2
        );
        assert_eq!(
            details["counts"]["requestedTitlePhrasePresentInCandidateTitle"],
            1
        );
        let row = &details["rows"][0];
        assert_eq!(row["providerClass"], "youtube");
        assert_eq!(row["sharedAction"], "inspect");
        assert_eq!(row["sharedDimensions"]["artists"], "unknown");
        assert_eq!(
            row["sanitizedCandidateTitle"],
            "Uxía & Javier Ruibal [redacted]"
        );
        assert!(row.get("title").is_none());
        assert!(row.get("artist").is_none());
        assert!(row.get("url").is_none());
        let encoded = serde_json::to_string(&details).unwrap();
        for private in [
            "private candidate title",
            "private candidate artist",
            "secret",
            "/Users/alice",
        ] {
            assert!(!encoded.contains(private));
        }

        let bounded = sanitize_candidate_title(&format!("Song {}", "word ".repeat(60))).unwrap();
        assert!(bounded.chars().count() <= 160);
        assert_eq!(
            sanitize_candidate_title("Uxía e Javier Ruival ''De tu casa a la mía''").as_deref(),
            Some("Uxía e Javier Ruival ''De tu casa a la mía''")
        );

        let mut payload = event(1);
        payload["phase"] = json!("candidate_gate_evidence_rows");
        payload["details"] = serde_json::Value::Object(details);
        let native_event = sanitize_event(payload).expect("candidate evidence is exported");
        assert_eq!(
            native_event.details["counts"]["candidatesEvaluatedBeforeForegroundCap"],
            2
        );
        assert_eq!(native_event.details["rows"][0]["gate"], "policy_inspect");
    }

    #[test]
    fn resolved_recording_assessments_keep_only_typed_decisions_and_counts() {
        let mut payload = event(1);
        payload["phase"] = json!("resolved_recording_assessment");
        payload["details"] = json!({
            "sharedAction":"reject",
            "sharedRelationship":"unresolved",
            "sharedDimensions":{
                "title":"conflict", "artists":"conflict", "guests":"unknown",
                "version":"conflict", "runtime":"agree", "isrc":"unknown", "work":"unknown"
            },
            "sharedReasons":["artistConflict", "versionConflict"],
            "alternativeKind":"performance",
            "proofStrength":"recordingIdentifier",
            "missingPerformerCount":2,
            "extraPerformerCount":1,
            "unresolvedAnnotationCount":3,
            "incompleteParsingSources":[
                "request:provenance.artistCredits",
                "candidate:sourceMetadata.descriptionCreditLine",
                "ignored:unsafe value with space"
            ],
            "requestedTitle":"private requested title",
            "candidateTitle":"private candidate title",
            "artist":"private artist",
            "url":"https://cdn.example/private?token=secret"
        });
        let native_event = sanitize_event(payload).expect("resolved assessment is exported");
        assert_eq!(native_event.phase, "resolved_recording_assessment");
        assert_eq!(native_event.details["sharedAction"], "reject");
        assert_eq!(native_event.details["sharedRelationship"], "unresolved");
        assert_eq!(
            native_event.details["sharedDimensions"]["artists"],
            "conflict"
        );
        assert_eq!(
            native_event.details["sharedReasons"],
            json!(["artistConflict", "versionConflict"])
        );
        assert_eq!(native_event.details["alternativeKind"], "performance");
        assert_eq!(native_event.details["proofStrength"], "recordingIdentifier");
        assert_eq!(native_event.details["missingPerformerCount"], 2);
        assert_eq!(native_event.details["extraPerformerCount"], 1);
        assert_eq!(native_event.details["unresolvedAnnotationCount"], 3);
        assert_eq!(
            native_event.details["incompleteParsingSources"],
            json!([
                "request:provenance.artistCredits",
                "candidate:sourceMetadata.descriptionCreditLine"
            ])
        );
        let encoded = serde_json::to_string(&native_event).unwrap();
        for private in [
            "private requested title",
            "private candidate title",
            "private artist",
            "cdn.example",
            "secret",
        ] {
            assert!(!encoded.contains(private));
        }
    }

    #[test]
    fn source_access_cause_retains_only_fixed_labels() {
        let safe = sanitize_details(json!({"sourceAccessCause":"po_token"}));
        assert_eq!(safe["sourceAccessCause"], "po_token");
        assert!(sanitize_details(
            json!({"sourceAccessCause":"https://private.invalid/?token=secret"})
        )
        .get("sourceAccessCause")
        .is_none());
    }

    #[test]
    fn extractor_reasons_retain_only_fixed_labels() {
        let safe = sanitize_details(json!({"helperExitCode":1,"stderr":"secret"}));
        assert_eq!(safe["helperExitCode"], 1);
        assert!(safe.get("stderr").is_none());
        assert!(sanitize_details(json!({"helperExitCode":9999}))
            .get("helperExitCode")
            .is_none());
        for reason in [
            "drm_protected",
            "tls_certificate",
            "helper_exception",
            "provider_response",
            "geo_restricted",
            "subscription_required",
            "provider_client",
            "helper_unpack_failed",
            "storage_unavailable",
            "access_denied",
            "sign_in_verification",
            "other",
        ] {
            let safe = sanitize_details(
                json!({"extractorReason":reason,"httpStatus":403,"stderr":"private token=secret"}),
            );
            assert_eq!(safe["extractorReason"], reason);
            assert_eq!(safe["httpStatus"], 403);
            assert!(safe.get("stderr").is_none());
        }
        assert!(sanitize_details(
            json!({"extractorReason":"https://private.invalid/?token=secret"})
        )
        .get("extractorReason")
        .is_none());
    }

    #[test]
    fn library_root_self_check_events_retain_only_counts() {
        let mut check_payload = event(2);
        check_payload["phase"] = json!("library_root_self_check");
        check_payload["details"] = json!({
            "rootsChecked": 2,
            "flaggedRoots": 1,
            "sampledCount": 200,
            "missingCount": 65,
            "configuredRootMissing": false,
            "budgetExhausted": true,
            "root": "/home/private/Music/dj",
            "path": "/home/private/Music/dj/song.flac",
        });
        let check_event = sanitize_event(check_payload).expect("self-check counts preserved");
        assert_eq!(check_event.details["rootsChecked"], 2);
        assert_eq!(check_event.details["flaggedRoots"], 1);
        assert_eq!(check_event.details["sampledCount"], 200);
        assert_eq!(check_event.details["missingCount"], 65);
        assert_eq!(check_event.details["configuredRootMissing"], false);
        assert_eq!(check_event.details["budgetExhausted"], true);
        assert!(check_event.details.get("root").is_none());
        assert!(check_event.details.get("path").is_none());

        let mut repair_payload = event(3);
        repair_payload["phase"] = json!("library_soulseek_metadata_repair");
        repair_payload["details"] = json!({
            "scannedCount": 12,
            "repairedCount": 7,
            "fileTaggedCount": 5,
            "storedFallbackCount": 2,
            "repairCompleted": false,
            "budgetExhausted": true,
            "path": "/home/private/Music/soulseek/secret.flac",
            "artist": "Private Artist",
            "title": "Private Track",
        });
        let repair_event = sanitize_event(repair_payload).expect("repair counts preserved");
        assert_eq!(repair_event.details["scannedCount"], 12);
        assert_eq!(repair_event.details["repairedCount"], 7);
        assert_eq!(repair_event.details["fileTaggedCount"], 5);
        assert_eq!(repair_event.details["storedFallbackCount"], 2);
        assert_eq!(repair_event.details["repairCompleted"], false);
        assert_eq!(repair_event.details["budgetExhausted"], true);
        assert!(repair_event.details.get("path").is_none());
        assert!(repair_event.details.get("artist").is_none());
        assert!(repair_event.details.get("title").is_none());
    }

    #[test]
    fn isrc_release_events_retain_bounded_lookup_and_verification_results() {
        let mut lookup = event(1);
        lookup["phase"] = json!("isrc_release_lookup");
        lookup["provider"] = json!("youtube");
        lookup["details"] =
            json!({"releaseLookupOutcome":"album_not_found","durationMs":540,"title":"private"});
        let safe = sanitize_event(lookup.clone()).expect("release lookup is exported");
        assert_eq!(safe.phase, "isrc_release_lookup");
        assert_eq!(safe.details["releaseLookupOutcome"], "album_not_found");
        assert_eq!(safe.details["durationMs"], 540);
        assert!(safe.details.get("title").is_none());

        lookup["details"]["releaseLookupOutcome"] = json!("unexpected provider text");
        let safe = sanitize_event(lookup).unwrap();
        assert!(safe.details.get("releaseLookupOutcome").is_none());

        let mut verification = event(2);
        verification["phase"] = json!("isrc_release_verification");
        verification["provider"] = json!("youtube");
        verification["details"] = json!({"ok":false});
        let safe = sanitize_event(verification).expect("release verification is exported");
        assert_eq!(safe.phase, "isrc_release_verification");
        assert_eq!(safe.details["ok"], false);
    }

    #[test]
    fn direct_youtube_skip_reasons_preserve_only_fixed_labels() {
        for reason in ["cached_extractor_metadata", "recent_direct_format_miss"] {
            let mut payload = event(1);
            payload["phase"] = json!("direct_youtube_skipped");
            payload["provider"] = json!("youtube");
            payload["details"] = json!({ "reason":reason, "stderr":"secret" });
            let safe = sanitize_event(payload).expect("direct skip event is retained");
            assert_eq!(safe.details["reason"], reason);
            assert!(safe.details.get("stderr").is_none());
        }

        let mut payload = event(2);
        payload["phase"] = json!("direct_youtube_skipped");
        payload["provider"] = json!("youtube");
        payload["details"] = json!({ "reason":"https://private.invalid/?token=secret" });
        let safe = sanitize_event(payload).expect("direct skip event is retained");
        assert!(safe.details.get("reason").is_none());
    }

    #[test]
    fn provider_helper_readiness_category_is_closed_and_secret_free() {
        let mut payload = event(8);
        payload["phase"] = json!("provider_helper_ready_end");
        payload["details"] = json!({
            "durationMs": 6076,
            "ok": false,
            "failureCategory": "helper_exited",
            "error": "private helper path /secret/token",
            "stderr": "raw helper output"
        });
        let safe_event = sanitize_event(payload).expect("readiness phase is exported");
        assert_eq!(safe_event.details["failureCategory"], "helper_exited");
        assert_eq!(safe_event.details["durationMs"], 6076);
        assert_eq!(safe_event.details["ok"], false);
        let encoded = serde_json::to_string(&safe_event).unwrap();
        assert!(!encoded.contains("private helper path"));
        assert!(!encoded.contains("raw helper output"));
        assert!(!encoded.contains("/secret/token"));

        for unsafe_value in [
            "private helper path",
            "http://127.0.0.1:1234/private-token",
            "spawn_error_with_os_path",
        ] {
            assert!(sanitize_details(json!({"failureCategory":unsafe_value}))
                .get("failureCategory")
                .is_none());
        }
    }

    #[test]
    fn redirect_diagnostic_classes_and_status_are_retained() {
        for class in ["googlevideo", "account", "other", "invalid"] {
            let safe = sanitize_details(json!({
                "status":302,
                "sourceHostClass":"googlevideo",
                "destinationHostClass":class,
                "redirectHop":1
            }));
            assert_eq!(safe["status"], 302);
            assert_eq!(safe["destinationHostClass"], class);
            assert_eq!(safe["redirectHop"], 1);
        }
    }

    #[test]
    fn bandcamp_linked_album_phases_keep_safe_timing_and_outcome() {
        let mut start = event(1);
        start["phase"] = json!("bandcamp_linked_album_lookahead_start");
        start["provider"] = json!("bandcamp");
        assert!(sanitize_event(start).is_some());

        let mut end = event(2);
        end["phase"] = json!("bandcamp_linked_album_lookup_end");
        end["provider"] = json!("bandcamp");
        end["details"] = json!({"elapsedMs":1975,"accepted":true,"rawAlbumHtml":"private value"});
        let safe = sanitize_event(end).unwrap();
        assert_eq!(safe.details["elapsedMs"], 1975);
        assert_eq!(safe.details["accepted"], true);
        assert!(!safe.details.contains_key("rawAlbumHtml"));
    }

    #[test]
    fn cached_search_phases_and_safe_audio_format_fields_survive() {
        for phase in [
            "playback_candidate_search_cache_miss",
            "playback_candidate_search_cache_hit",
            "playback_candidate_search_cache_waited_hit",
            "playback_provider_search_page",
            "preview_audio_cache_hit",
            "preview_audio_cache_miss",
            "preview_audio_lookup_start",
            "preview_audio_lookup_join",
            "preview_audio_lookup_cancelled",
            "preview_audio_lookup_end",
            "preview_audio_profile_cooldown",
        ] {
            assert!(phase_is_allowed(phase), "missing phase {phase}");
        }
        let mut payload = event(5);
        payload["phase"] = json!("playback_candidate_search_cache_miss");
        payload["details"] = json!({
            "waitedForGate":true,
            "observedElapsedMs":14.0,
            "resultCount":3,
            "rowCount":4,
            "parsedCount":3,
            "rejectedCount":1,
            "role":"head",
            "codec":"opus",
            "container":"webm",
            "formatId":"251",
            "sampleRateHz":48000,
            "channels":2,
            "bitDepth":24,
            "bitrateKbps":160,
            "durationSeconds":212.5,
            "expectedContentLength":123456,
            "rangeStart":0,
            "rangeEnd":1023,
            "expiresInSeconds":60,
            "sharedLookupId":"550e8400-e29b-41d4-a716-446655440000",
            "errorClass":"connect",
            "rawError":"private URL https://secret.invalid"
        });
        let sanitized = sanitize_event(payload).unwrap();
        for field in [
            "waitedForGate",
            "observedElapsedMs",
            "resultCount",
            "rowCount",
            "parsedCount",
            "rejectedCount",
            "role",
            "codec",
            "container",
            "formatId",
            "sampleRateHz",
            "channels",
            "bitDepth",
            "bitrateKbps",
            "durationSeconds",
            "expectedContentLength",
            "rangeStart",
            "rangeEnd",
            "expiresInSeconds",
            "sharedLookupId",
            "errorClass",
        ] {
            assert!(sanitized.details.contains_key(field), "lost {field}");
        }
        assert!(!sanitized.details.contains_key("rawError"));
        assert!(!serde_json::to_string(&sanitized)
            .unwrap()
            .contains("secret.invalid"));
        for format_id in ["1", "139", "9999"] {
            assert_eq!(
                sanitize_details(json!({"formatId":format_id}))["formatId"],
                format_id
            );
        }
        for format_id in ["12345", "format-139", ""] {
            assert!(sanitize_details(json!({"formatId":format_id}))
                .get("formatId")
                .is_none());
        }
    }

    #[test]
    fn lastfm_catalog_lead_diagnostics_keep_outcome_without_query_or_identity() {
        let mut lead = event(1);
        lead["phase"] = json!("lastfm_catalog_lead");
        lead["provider"] = json!("youtube");
        lead["details"] =
            json!({"lastfmCatalogLeadOutcome":"timeout","query":"private","isrc":"USABC1234567"});
        let sanitized = sanitize_event(lead.clone()).unwrap();
        assert_eq!(sanitized.details["lastfmCatalogLeadOutcome"], "timeout");
        assert_eq!(sanitized.details.len(), 1);
        lead["details"]["lastfmCatalogLeadOutcome"] = json!("private failure");
        assert!(sanitize_event(lead)
            .unwrap()
            .details
            .get("lastfmCatalogLeadOutcome")
            .is_none());
    }

    #[test]
    fn deezer_occurrence_check_exports_only_known_gate_codes() {
        let mut recovery = event(1);
        recovery["phase"] = json!("deezer_occurrence_check");
        recovery["provider"] = json!("deezer");
        recovery["details"] = json!({
            "deezerOccurrenceCheck": "spotify_context_missing",
            "sourceUrl": "https://example.invalid/private",
            "rawError": "private",
        });
        let sanitized = sanitize_event(recovery.clone()).unwrap();
        assert_eq!(sanitized.phase, "deezer_occurrence_check");
        assert_eq!(
            sanitized.details["deezerOccurrenceCheck"],
            "spotify_context_missing"
        );
        assert_eq!(sanitized.details.len(), 1);
        recovery["details"]["deezerOccurrenceCheck"] = json!("arbitrary provider response");
        assert!(!sanitize_event(recovery)
            .unwrap()
            .details
            .contains_key("deezerOccurrenceCheck"));
    }

    #[test]
    fn deezer_recovery_retains_only_bounded_outcomes() {
        let mut recovery = event(1);
        recovery["phase"] = json!("deezer_release_recovery");
        recovery["provider"] = json!("deezer");
        for outcome in [
            "explicit_source",
            "fallback_disabled",
            "ineligible_failure",
            "insufficient_time",
            "extraction_budget",
            "fingerprint_unavailable",
            "no_nomination",
            "nomination_not_ready",
            "candidate_excluded",
            "occurrence_unconfirmed",
            "occurrence_conflict",
            "nomination_lookup_timeout",
            "task_cancelled",
            "release_lookup_failed",
            "task_failed",
            "unverified",
            "verified",
        ] {
            recovery["details"] = json!({"deezerRecoveryOutcome": outcome, "rawError": "private"});
            let sanitized = sanitize_event(recovery.clone()).unwrap();
            assert_eq!(sanitized.provider, "deezer");
            assert_eq!(sanitized.details["deezerRecoveryOutcome"], outcome);
            assert!(!sanitized.details.contains_key("rawError"));
        }
        recovery["details"] = json!({"deezerRecoveryOutcome": "arbitrary provider response"});
        assert!(!sanitize_event(recovery)
            .unwrap()
            .details
            .contains_key("deezerRecoveryOutcome"));
        assert_eq!(
            sanitize_details(json!({"releaseLookupOrigin":"deezerNomination"}))
                ["releaseLookupOrigin"],
            "deezerNomination",
        );
    }

    #[test]
    fn lexical_preflight_phases_retain_only_bounded_scope_and_outcome() {
        for phase in [
            "alias_lexical_preflight_start",
            "alias_lexical_preflight_end",
        ] {
            assert!(phase_is_allowed(phase), "missing phase {phase}");
        }

        let mut start = event(1);
        start["phase"] = json!("alias_lexical_preflight_start");
        start["provider"] = json!("catalog");
        start["details"] = json!({
            "scope":"exact_linked_release_lexical_alias",
            "url":"https://private.example/path?token=secret",
            "rawResponse":"private metadata",
        });
        let sanitized_start = sanitize_event(start).expect("lexical start is retained");
        assert_eq!(
            sanitized_start.details["scope"],
            "exact_linked_release_lexical_alias"
        );
        assert_eq!(sanitized_start.details.len(), 1);

        let mut end = event(2);
        end["phase"] = json!("alias_lexical_preflight_end");
        end["provider"] = json!("catalog");
        end["details"] = json!({
            "scope":"exact_linked_release_lexical_alias",
            "outcome":"no_eligible_alias",
            "requests":99,
            "durationMs":7136,
            "error":"private response body",
            "query":"private query",
            "headers":{"authorization":"private"},
        });
        let sanitized_end = sanitize_event(end).expect("lexical end is retained");
        assert_eq!(
            sanitized_end.details["scope"],
            "exact_linked_release_lexical_alias"
        );
        assert_eq!(sanitized_end.details["outcome"], "no_eligible_alias");
        assert_eq!(sanitized_end.details["requests"], 24);
        assert_eq!(sanitized_end.details["durationMs"], 7136);
        assert_eq!(sanitized_end.details.len(), 4);

        for outcome in [
            "completed",
            "no_eligible_alias",
            "rate_limited",
            "temporarily_unavailable",
            "budget_exhausted",
            "unavailable",
        ] {
            let mut end = event(2);
            end["phase"] = json!("alias_lexical_preflight_end");
            end["provider"] = json!("catalog");
            end["details"] = json!({
                "scope":"exact_linked_release_lexical_alias",
                "outcome":outcome,
            });
            let sanitized = sanitize_event(end).expect("lexical end is retained");
            assert_eq!(sanitized.details["outcome"], outcome);
        }

        let mut invalid = event(3);
        invalid["phase"] = json!("alias_lexical_preflight_end");
        invalid["details"] = json!({
            "scope":"freeform attacker content",
            "outcome":"private failure text",
            "requests":3,
            "durationMs":5,
        });
        let sanitized_invalid = sanitize_event(invalid).expect("phase remains visible");
        assert_eq!(sanitized_invalid.details.get("scope"), None);
        assert_eq!(sanitized_invalid.details.get("outcome"), None);
        assert_eq!(sanitized_invalid.details["requests"], 3);
        assert_eq!(sanitized_invalid.details["durationMs"], 5);
    }

    #[test]
    fn exported_operation_correlations_require_known_uuid_forms() {
        let mut payload = event(6);
        payload["nativeOperationId"] = json!("track-title-secret");
        payload["nativeSeekOperationId"] = json!("native-not-a-uuid");
        payload["sharedLookupId"] = json!("lookup:arbitrary");
        let sanitized = sanitize_event(payload).unwrap();
        assert_eq!(sanitized.native_operation_id, None);
        assert_eq!(sanitized.native_seek_operation_id, None);
        assert_eq!(sanitized.shared_lookup_id, None);

        let operation_uuid = uuid::Uuid::new_v4();
        let mut payload = event(7);
        payload["nativeOperationId"] = json!(format!("native-{operation_uuid}"));
        payload["nativeSeekOperationId"] = json!(format!("preparation:{operation_uuid}"));
        payload["sharedLookupId"] = json!(operation_uuid.to_string());
        let sanitized = sanitize_event(payload).unwrap();
        assert_eq!(
            sanitized.native_operation_id,
            Some(format!("native-{operation_uuid}"))
        );
        assert_eq!(
            sanitized.native_seek_operation_id,
            Some(format!("preparation:{operation_uuid}"))
        );
        assert_eq!(sanitized.shared_lookup_id, Some(operation_uuid.to_string()));
    }
}

#[cfg(test)]
mod helper_version_privacy_tests {
    #[test]
    fn arbitrary_helper_suffixes_are_not_exported() {
        assert_eq!(
            super::numeric_helper_version("tool 1.2.3-privateAccountSecret"),
            Some("1.2.3".into())
        );
        assert_eq!(
            super::numeric_helper_version("v24.21.0"),
            Some("24.21.0".into())
        );
        assert_eq!(
            super::numeric_helper_version("https://private.example/1.2.3?token=secret"),
            None
        );
        assert_eq!(super::numeric_helper_version("SECRET=value"), None);
    }
}

#[cfg(test)]
mod native_timeline_tests {
    use super::*;
    use serde_json::json;
    fn snapshot() -> Value {
        serde_json::json!({"engine":"native","status":"playing","generation":1,"seekSerial":0,"entryId":uuid::Uuid::new_v4().to_string(),"position":12,"duration":24})
    }
    #[test]
    fn disabled_native_recorder_has_no_observations_or_state_changes() {
        let mut ring = NativeEventRing::default();
        let value = snapshot();
        assert!(native_admit(
            &mut ring,
            false,
            &value,
            NativeDiagnosticMoment::Snapshot,
            std::time::Instant::now()
        )
        .is_none());
        assert_eq!(ring.sequence, 0);
        assert!(ring.events.is_empty());
        assert!(ring.last.is_none());
    }
    #[test]
    fn clearing_invalidates_an_observation_already_admitted_before_projection() {
        let mut ring = NativeEventRing::default();
        let value = snapshot();
        let now = std::time::Instant::now();
        let old = native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Snapshot,
            now,
        )
        .unwrap();
        clear_native(&mut ring);
        let event = |reservation: NativeReservation| NativePlaybackDiagnosticEvent {
            sequence: reservation.sequence,
            at_unix_ms: 0,
            elapsed_ms: reservation.elapsed_ms,
            moment: "snapshot".into(),
            playback: json!({"engine":"native"}),
        };
        assert!(!native_publish(&mut ring, old, event(old)));
        assert!(ring.events.is_empty());
        assert_eq!(ring.sequence, 0);
        let fresh = native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Snapshot,
            now,
        )
        .unwrap();
        assert_ne!(old.epoch, fresh.epoch);
        assert!(native_publish(&mut ring, fresh, event(fresh)));
        assert_eq!(ring.events.len(), 1);
    }

    #[test]
    fn disabling_invalidates_outstanding_projection_without_deleting_prior_evidence() {
        let mut ring = NativeEventRing::default();
        let value = snapshot();
        let now = std::time::Instant::now();
        let token = native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Snapshot,
            now,
        )
        .unwrap();
        let event = |sequence| NativePlaybackDiagnosticEvent {
            sequence,
            at_unix_ms: 0,
            elapsed_ms: 0,
            moment: "snapshot".into(),
            playback: json!({}),
        };
        native_append(&mut ring, event(0));
        invalidate_native_projections(&mut ring);
        assert!(!native_publish(&mut ring, token, event(token.sequence)));
        assert_eq!(ring.events.len(), 1);
        assert!(native_admit(
            &mut ring,
            false,
            &value,
            NativeDiagnosticMoment::Snapshot,
            now
        )
        .is_none());
        assert!(native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Snapshot,
            now
        )
        .is_some());
    }

    #[test]
    fn native_progress_is_throttled_but_owner_changes_and_real_eof_are_immediate() {
        let mut ring = NativeEventRing::default();
        let mut value = snapshot();
        let now = std::time::Instant::now();
        assert!(native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Snapshot,
            now
        )
        .is_some());
        value["position"] = json!(13);
        assert!(native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Progress,
            now + std::time::Duration::from_secs(1)
        )
        .is_none());
        assert!(native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Progress,
            now + std::time::Duration::from_secs(5)
        )
        .is_some());
        value["seekSerial"] = json!(1);
        assert!(native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::Snapshot,
            now + std::time::Duration::from_millis(5100)
        )
        .is_some());
        assert!(native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::CleanEof,
            now + std::time::Duration::from_millis(5200)
        )
        .is_some());
        assert!(native_admit(
            &mut ring,
            true,
            &value,
            NativeDiagnosticMoment::OutputEnded,
            now + std::time::Duration::from_millis(5300)
        )
        .is_some());
    }
    #[test]
    fn native_ring_is_bounded_and_retains_explicit_final_eof() {
        let mut ring = NativeEventRing::default();
        for sequence in 1..=MAX_NATIVE_EVENTS as u64 + 2 {
            native_append(
                &mut ring,
                NativePlaybackDiagnosticEvent {
                    sequence,
                    at_unix_ms: 0,
                    elapsed_ms: sequence,
                    moment: if sequence == MAX_NATIVE_EVENTS as u64 + 2 {
                        "clean_eof"
                    } else {
                        "progress"
                    }
                    .into(),
                    playback: json!({"engine":"native","position":sequence}),
                },
            );
        }
        assert_eq!(ring.events.len(), MAX_NATIVE_EVENTS);
        assert_eq!(ring.dropped, 2);
        assert_eq!(ring.events.back().unwrap().moment, "clean_eof");
        native_append(
            &mut ring,
            NativePlaybackDiagnosticEvent {
                sequence: 9999,
                at_unix_ms: 0,
                elapsed_ms: 0,
                moment: "snapshot".into(),
                playback: json!({"arbitrary":"x".repeat(MAX_NATIVE_EVENT_BYTES)}),
            },
        );
        assert_eq!(ring.dropped, 3);
        assert_eq!(ring.events.back().unwrap().moment, "clean_eof");
    }
    #[test]
    fn native_ring_orders_concurrent_projection_completions_by_admission() {
        let mut ring = NativeEventRing::default();
        for sequence in [2, 1] {
            native_append(
                &mut ring,
                NativePlaybackDiagnosticEvent {
                    sequence,
                    at_unix_ms: 0,
                    elapsed_ms: 0,
                    moment: "snapshot".into(),
                    playback: json!({}),
                },
            );
        }
        assert_eq!(
            ring.events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }
    #[test]
    fn explicit_export_fingerprint_is_exact_streamed_and_bounded() {
        let (hash, bytes) = fingerprint_reader(&mut std::io::Cursor::new(b"abc"), 3).unwrap();
        assert_eq!(bytes, 3);
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            fingerprint_reader(&mut std::io::Cursor::new(b"abcd"), 3).unwrap_err(),
            "too_large"
        );
    }
}

#[cfg(test)]
mod spotify_role_telemetry_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn role_lookup_stage_and_outcome_survive_both_sanitizer_passes() {
        let cases = [
            ("service", "service_missing", false),
            ("service", "service_unavailable", false),
            ("request", "request_rejected", false),
            ("account_status", "operation_failed", false),
            ("exact_search", "operation_failed", false),
            ("exact_search", "invalid_result", false),
            ("catalog_identity", "identity_mismatch", false),
            ("search_account", "account_mismatch", false),
            ("credits_operation", "operation_failed", false),
            ("credits_account", "account_mismatch", false),
            ("credits_binding", "binding_rejected", false),
            ("account_recheck", "operation_failed", false),
            ("account_recheck", "account_mismatch", false),
            ("retain_context", "available", true),
            ("retain_context", "binding_rejected", false),
        ];
        for (stage, outcome, available) in cases {
            let details = sanitize_details(json!({"roleStage":stage,"roleOutcome":outcome,
                "durationMs":5,"available":available,"rawError":"private-canary",
                "query":"private-canary","trackId":"private-canary","url":"https://private.invalid"}));
            let event = sanitize_event(json!({"resolutionId":"00000000-0000-4000-8000-000000000001",
                "atUnixMs":1,"elapsedMs":5,"phase":"spotify_track_role_context","provider":"spotify","details":details})).unwrap();
            assert_eq!(event.phase, "spotify_track_role_context");
            assert_eq!(event.provider, "spotify");
            assert_eq!(event.details["roleStage"], stage);
            assert_eq!(event.details["roleOutcome"], outcome);
            assert_eq!(event.details["available"], available);
            assert_eq!(event.details["durationMs"], 5);
            assert_eq!(event.details.len(), 4);
            assert!(!serde_json::to_string(&event).unwrap().contains("private"));
        }
    }
    #[test]
    fn role_lookup_diagnostics_reject_arbitrary_stage_outcome_and_availability_values() {
        let details = sanitize_details(json!({"roleStage":"Bearer private-canary",
            "roleOutcome":"https://private.invalid/?token=private-canary","available":"private-canary","durationMs":5}));
        assert_eq!(details.len(), 1);
        assert_eq!(details["durationMs"], 5);
    }
}
