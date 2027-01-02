//! Authoritative native playback session shared by the UI, automation and media controls.
use crate::{
    native_output::{
        BufferingDiagnostics, DecoderDiagnostics, NativeOutput, OutputCommand, OutputEvent,
        PreloadHandoff,
    },
    playback_history::PlaybackHistory,
    playback_radio::RadioEvent,
    playing_track_identification::PlayingTrackIdentifications,
};
use burrata_core::models::{Candidate, Chapter, Track};
use burrata_providers::{
    acquisition::AcquisitionManager, playback_sources::PreloadResolution, radio::RadioStation,
};
use burrata_store::storage::Store;
use serde::Serialize;
use serde_json::{json, Value};
#[path = "directory_radio.rs"]
mod directory_radio;
#[path = "failed_track_traversal.rs"]
mod failed_track_traversal;
#[path = "playback_album.rs"]
mod playback_album;
#[path = "saved_queue.rs"]
mod saved_queue;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const SESSION_KEY: &str = "nativePlaybackSession.v1";
const QUEUE_KEY: &str = "nativePlaybackQueue.v1";
const ENGINE_KEY: &str = "playbackEngine.v1";
const STEADY_BUFFERING_RECOVERY_DELAY: Duration = burrata_core::playback_policy::BUFFERING_GRACE;
const RECURRING_STALL_WINDOW: Duration = Duration::from_secs(90);
const RECOVERY_HEALTHY_RESET: Duration = Duration::from_secs(60);
const MAX_RECURRING_SOURCE_SWAPS: u8 = 2;
const MAX_PENDING_NATIVE_SOURCES: usize = 4;
const PENDING_NATIVE_SOURCE_TTL: Duration = Duration::from_secs(30);

fn preparation_window_seconds(override_value: Option<&str>) -> f64 {
    match override_value {
        Some("45") => 45.,
        _ => 30.,
    }
}

/// Queue-owned preparation only: stable identity facts and anonymous search
/// rows. It never resolves an expiring URL, extracts audio or starts a decoder.
pub async fn warm_upcoming_playback_identity(
    acquisition: &AcquisitionManager,
    store: &Store,
    track: &Track,
    settings: &burrata_core::models::Settings,
    providers: &[String],
    cancel: watch::Receiver<bool>,
    deadline: burrata_providers::playback_sources::PlaybackDeadline,
    trace: &burrata_providers::playback_sources::SourceTrace,
) -> Result<usize, String> {
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if deadline.remaining().is_zero() {
        return Err("Playback candidate preparation deadline expired".into());
    }
    if track.local_path.is_some()
        || track.playback_range.is_some()
        || burrata_providers::playback_sources::source_resolution_is_pinned(
            track, false, settings, true,
        )
    {
        return Ok(0);
    }
    let identity = burrata_core::recording_identity::RecordingIdentity::from_track(track);
    let aliases_missing =
        !burrata_providers::artist_credit_aliases::cached_verified_playback_artist_aliases(
            store, track,
        )
        .has_verified_credit_sets();
    let alias_eligible = burrata_providers::artist_alias_lookup::enabled()
        && aliases_missing
        && (track.provider == "spotify"
            || track.provider == "catalog"
                && matches!(
                    track.provenance["catalogProvider"].as_str(),
                    Some("musicbrainz" | "discogs")
                )
            || matches!(
                track.provider.as_str(),
                "beatport" | "traxsource" | "local" | "radio_song"
            ) && identity.isrc.is_some()
                && !identity.identifier_conflict);
    let duration_missing = track.duration_seconds.is_none()
        && track.provenance["manualFields"]["durationSeconds"].as_bool() != Some(true);
    let raw_search = async {
        let mut count = 0;
        // Keep the configured provider order; each provider warms just its
        // canonical query so late aliases retain the existing expansion slot.
        for provider in providers {
            if !matches!(provider.as_str(), "youtube" | "soundcloud" | "monochrome") {
                continue;
            }
            count += acquisition
                .warm_canonical_playback_query_cancelled(
                    track,
                    provider,
                    settings,
                    cancel.clone(),
                    deadline,
                )
                .await?;
        }
        Ok(count)
    };
    let identity_preparation = async {
        let alias_work = async {
            if alias_eligible {
                let completed = burrata_providers::artist_alias_lookup::lookup(
                    acquisition,
                    track,
                    cancel.clone(),
                    deadline,
                    trace,
                )
                .await
                .is_ok();
                completed
                    && burrata_providers::artist_credit_aliases::cached_verified_playback_artist_aliases(
                        store, track,
                    )
                    .has_verified_credit_sets()
            } else {
                !aliases_missing
            }
        };
        let duration_work = async {
            if duration_missing {
                matches!(
                    acquisition
                        .prepare_catalog_duration_track(
                            track,
                            burrata_providers::discogs_duration_orchestration::CatalogDurationPolicy {
                                matching_level: settings.matching_level,
                                flexible_options: settings.flexible_matching,
                            },
                            cancel.clone(),
                            deadline.instant(),
                        )
                        .await,
                    Ok(Some(_))
                )
            } else {
                false
            }
        };
        let (alias_ready, duration_ready) = tokio::join!(alias_work, duration_work);
        if !*cancel.borrow() && !deadline.remaining().is_zero() {
            trace.event("next_preparation_identity_end",&track.provider,json!({"aliasesRequested":alias_eligible,"aliasesReady":alias_ready,"durationRequested":duration_missing,"durationReady":duration_ready}));
        }
    };
    finish_upcoming_preparation(cancel.clone(), deadline, raw_search, identity_preparation).await
}

async fn finish_upcoming_preparation(
    cancel: watch::Receiver<bool>,
    deadline: burrata_providers::playback_sources::PlaybackDeadline,
    raw_search: impl std::future::Future<Output = Result<usize, String>>,
    identity_preparation: impl std::future::Future<Output = ()>,
) -> Result<usize, String> {
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if deadline.remaining().is_zero() {
        return Err("Playback candidate preparation deadline expired".into());
    }
    let result = tokio::select! {
        biased;
        _=burrata_providers::playback_sources::wait_for_cancellation(cancel.clone())=>return Err("Cancelled".into()),
        _=tokio::time::sleep_until(deadline.instant())=>return Err("Playback candidate preparation deadline expired".into()),
        result=async { let (raw,())=tokio::join!(raw_search,identity_preparation);raw }=>result,
    };
    // Optional identity services validate their own app-owned fingerprints and
    // cancellation before retaining proof. This fence also prevents a stale
    // occurrence from reporting readiness to its owner.
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if deadline.remaining().is_zero() {
        return Err("Playback candidate preparation deadline expired".into());
    }
    result
}

/// Remaining playback time at which a failed scheduled preparation retries.
const PRELOAD_RETRY_REMAINING_SECONDS: f64 = 10.0;
/// A retry needs at least this long before the handoff to finish a lookup.
const PRELOAD_RETRY_MIN_SECONDS: f64 = 3.0;

#[derive(Debug, PartialEq, Eq)]
enum PreloadRetry {
    Now,
    Wait,
    Skip,
}

/// Transient failures can succeed on a second attempt; identity rejections,
/// missing sources and local failures cannot.
fn preload_failure_is_transient(error: &str) -> bool {
    use burrata_core::playback_failure::FailureCategory::*;
    matches!(
        burrata_core::playback_failure::classify(error).category,
        Timeout | Network | RateLimited | SourceAccess
    )
}

/// `remaining` is playback time left (None when unknown); `until_handoff` is
/// the time left before the preparation deadline.
fn preload_retry_decision(remaining: Option<f64>, until_handoff: f64) -> PreloadRetry {
    if until_handoff < PRELOAD_RETRY_MIN_SECONDS {
        return PreloadRetry::Skip;
    }
    match remaining {
        Some(remaining) if remaining > PRELOAD_RETRY_REMAINING_SECONDS => PreloadRetry::Wait,
        _ => PreloadRetry::Now,
    }
}

async fn wait_for_preload_retry(
    handoff: tokio::time::Instant,
    updates: &mut watch::Receiver<Value>,
    cancel: watch::Receiver<bool>,
    remaining: impl Fn() -> Option<Option<f64>>,
) -> bool {
    loop {
        let Some(position_left) = remaining() else {
            return false;
        };
        let until = handoff
            .saturating_duration_since(tokio::time::Instant::now())
            .as_secs_f64();
        match preload_retry_decision(position_left, until) {
            PreloadRetry::Now => return true,
            PreloadRetry::Skip => return false,
            PreloadRetry::Wait => {}
        }
        tokio::select! {
            biased;
            _ = burrata_providers::playback_sources::wait_for_cancellation(cancel.clone()) => return false,
            _ = tokio::time::sleep_until(handoff - Duration::from_secs_f64(PRELOAD_RETRY_MIN_SECONDS)) => return false,
            changed = updates.changed() => if changed.is_err() { return false },
        }
    }
}

fn configured_preparation_window_seconds() -> f64 {
    #[cfg(debug_assertions)]
    {
        preparation_window_seconds(
            std::env::var("BURRATA_DIAGNOSTIC_NEXT_PREPARATION_SECONDS")
                .ok()
                .as_deref(),
        )
    }
    #[cfg(not(debug_assertions))]
    {
        30.
    }
}

fn startup_deadline(request_started: Instant, first_audio_seen: bool) -> Instant {
    if first_audio_seen {
        Instant::now() + burrata_providers::playback_sources::playback_resolution_deadline()
    } else {
        request_started + burrata_providers::playback_sources::playback_resolution_deadline()
    }
}
fn steady_buffering_deadline(buffering_started: Instant) -> Instant {
    buffering_started + STEADY_BUFFERING_RECOVERY_DELAY
}
fn operation_deadline(operation_started: Instant) -> Instant {
    operation_started + burrata_providers::playback_sources::playback_resolution_deadline()
}
fn ready_seek_watchdog_deadline(status: &str, operation_started: Instant) -> Option<Instant> {
    (status != "paused").then(|| operation_deadline(operation_started))
}
fn seek_watchdog_waiting_for_audio(
    current_generation: u64,
    status: &str,
    watched_generation: u64,
    current_epoch: u64,
    watched_epoch: u64,
) -> bool {
    current_generation == watched_generation
        && current_epoch == watched_epoch
        && status == "buffering"
}
fn automation_start_still_owned(
    original: &Value,
    current: &Value,
    current_failure_skip_origin: Option<&str>,
) -> bool {
    let Some(generation) = original["generation"].as_u64() else {
        return false;
    };
    if current["generation"].as_u64() == Some(generation) {
        // Soft transitions can take operation ownership before switching
        // decoder generations. A queue edit can retain the decoder and seek
        // position while replacing its queue entry.
        return original.pointer("/diagnostics/operationId")
            == current.pointer("/diagnostics/operationId")
            && original["seekSerial"] == current["seekSerial"];
    }
    if !current["generation"]
        .as_u64()
        .is_some_and(|next| next > generation)
        || original["seekSerial"] != current["seekSerial"]
    {
        return false;
    }
    // A failed occurrence starts a new decoder operation within the same queue.
    let original_start = original["failureSkipOrigin"].as_str().or_else(|| {
        original
            .pointer("/diagnostics/operationId")
            .and_then(Value::as_str)
    });
    if original_start.is_some_and(|id| current_failure_skip_origin == Some(id))
        && original["queueRevision"]
            .as_u64()
            .is_some_and(|revision| current["queueRevision"].as_u64() == Some(revision))
    {
        return true;
    }
    // Recovery owns a new decoder generation, but retains the initiating
    // operation/occurrence. A new play, queue transition or seek must still win.
    original.pointer("/diagnostics/operationId") == current.pointer("/diagnostics/operationId")
        && original["entryId"]
            .as_str()
            .is_some_and(|id| current["entryId"].as_str() == Some(id))
        && (current["generation"].as_u64().is_some_and(|generation| {
            current
                .pointer("/diagnostics/startupRescueGeneration")
                .and_then(Value::as_u64)
                == Some(generation)
                && original
                    .pointer("/diagnostics/operationId")
                    .and_then(Value::as_str)
                    .is_some()
        }) || current
            .pointer("/diagnostics/recoveryCount")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > original
                .pointer("/diagnostics/recoveryCount")
                .and_then(Value::as_u64)
                .unwrap_or(0))
}

async fn wait_for_automation_start(
    mut updates: watch::Receiver<Value>,
    original: Value,
) -> Result<Value, String> {
    loop {
        let value = updates.borrow().clone();
        if !automation_start_still_owned(&original, &value, value["failureSkipOrigin"].as_str()) {
            return Err("Playback request was superseded".into());
        }
        match value["status"].as_str() {
            Some("playing") => return Ok(value),
            Some("failed") => {
                return Err(value["playerMessage"]
                    .as_str()
                    .unwrap_or("Playback failed")
                    .to_owned())
            }
            Some("paused" | "idle" | "ended") => return Err("Playback did not start".into()),
            _ => {}
        }
        updates
            .changed()
            .await
            .map_err(|_| "Player stopped".to_owned())?;
    }
}

async fn wait_for_ready_seek_audio(
    mut updates: watch::Receiver<Value>,
    generation: u64,
    epoch: u64,
    deadline: Instant,
    current: impl Fn() -> (u64, String, u64) + Send + Sync + 'static,
) -> bool {
    let waiting_for_audio = async {
        loop {
            let (current_generation, status, current_epoch) = current();
            if !seek_watchdog_waiting_for_audio(
                current_generation,
                &status,
                generation,
                current_epoch,
                epoch,
            ) || updates.changed().await.is_err()
            {
                return;
            }
        }
    };
    tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), waiting_for_audio)
        .await
        .is_err()
        && {
            let (current_generation, status, current_epoch) = current();
            seek_watchdog_waiting_for_audio(
                current_generation,
                &status,
                generation,
                current_epoch,
                epoch,
            )
        }
}
const MAX_PLAYBACK_QUEUE_PAGE: usize = 200;

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebViewPlaybackHandoff {
    pub handoff_id: String,
    pub source_generation: u64,
    pub seek_serial: u64,
    pub target_position: f64,
    pub tracks: Vec<Track>,
    pub entry_ids: Vec<String>,
    pub index: usize,
    pub session_id: String,
    pub entry_id: String,
    pub paused: bool,
    pub volume: f64,
    pub repeat: String,
    pub shuffle: bool,
    pub candidate: Candidate,
    pub recorded: bool,
}

/// One-use handoff envelope for a source already resolved and retained in Rust.
/// It intentionally carries no URL, headers, key, or serialized AudioSource.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolvedSourceHandoff {
    pub handoff_id: String,
    pub source_handle: String,
    pub source_generation: u64,
    pub seek_serial: u64,
    pub target_position: f64,
    pub tracks: Vec<Track>,
    pub entry_ids: Vec<String>,
    pub index: usize,
    pub session_id: String,
    pub entry_id: String,
    pub paused: bool,
    pub volume: f64,
    pub repeat: String,
    pub shuffle: bool,
    pub recorded: bool,
}

struct PendingNativeSource {
    source_generation: u64,
    request_track: Track,
    explicit_source: bool,
    matching_level: burrata_providers::recording_match::MatchLevel,
    expires_at: Instant,
    resolved: burrata_providers::playback_sources::ResolvedSource,
}

fn pending_source_owner_matches(
    source: &PendingNativeSource,
    handoff: &ResolvedSourceHandoff,
    target_track: &Track,
    now: Instant,
) -> bool {
    source.expires_at > now
        && source.source_generation == handoff.source_generation
        && native_handoff_track_identity_matches(&source.request_track, target_track)
}

fn native_handoff_track_identity_matches(expected: &Track, actual: &Track) -> bool {
    expected.id == actual.id
        && expected.provider == actual.provider
        && expected.provider_id == actual.provider_id
        && expected.source_url == actual.source_url
        && expected.artist == actual.artist
        && expected.title == actual.title
        && expected.version == actual.version
        && expected.album == actual.album
        && expected.album_artist == actual.album_artist
        && expected.recording_date == actual.recording_date
        && expected.track_number == actual.track_number
        && expected.track_total == actual.track_total
        && expected.disc_number == actual.disc_number
        && expected.disc_total == actual.disc_total
        && expected.remixers == actual.remixers
        && expected.label == actual.label
        && expected.release_date == actual.release_date
        && expected.catalog_number == actual.catalog_number
        && expected.duration_seconds == actual.duration_seconds
        && expected.isrc == actual.isrc
        && expected.playback_range == actual.playback_range
        && expected.asset_id == actual.asset_id
        && expected.local_path == actual.local_path
        // Provenance carries the authority and source context for identity
        // evidence. Other mutable library state (favorite/local availability,
        // artwork, play count) is intentionally outside this binding.
        && expected.provenance == actual.provenance
}

fn resolved_match_level(
    resolved: &burrata_providers::playback_sources::ResolvedSource,
) -> Option<burrata_providers::recording_match::MatchLevel> {
    let value = resolved.quality.get("matchLevel")?.as_str()?;
    match value {
        "exact" => Some(burrata_providers::recording_match::MatchLevel::Exact),
        "balanced" => Some(burrata_providers::recording_match::MatchLevel::Balanced),
        "flexible" => Some(burrata_providers::recording_match::MatchLevel::Flexible),
        _ => None,
    }
}

fn pending_source_policy_matches(
    source: &PendingNativeSource,
    current: burrata_providers::recording_match::MatchLevel,
) -> bool {
    source.matching_level == current && resolved_match_level(&source.resolved) == Some(current)
}

fn validate_resolved_handoff_occurrence(handoff: &ResolvedSourceHandoff) -> Result<&Track, String> {
    if uuid::Uuid::parse_str(&handoff.handoff_id).is_err()
        || uuid::Uuid::parse_str(&handoff.source_handle).is_err()
        || handoff.session_id.trim().is_empty()
        || handoff.session_id.len() > 128
        || handoff.session_id.chars().any(char::is_control)
        || handoff.entry_id.trim().is_empty()
        || handoff.entry_id.len() > 200
        || handoff.entry_id.chars().any(char::is_control)
    {
        return Err("Invalid native source handoff identity".into());
    }
    if handoff.index >= handoff.tracks.len()
        || handoff.entry_ids.len() != handoff.tracks.len()
        || handoff.entry_ids.get(handoff.index) != Some(&handoff.entry_id)
        || handoff
            .entry_ids
            .iter()
            .any(|id| id.trim().is_empty() || id.len() > 200 || id.chars().any(char::is_control))
        || handoff.entry_ids.iter().collect::<HashSet<_>>().len() != handoff.entry_ids.len()
    {
        return Err("Playback queue occurrence identity is inconsistent".into());
    }
    handoff
        .tracks
        .get(handoff.index)
        .ok_or_else(|| "Playback queue position is out of range".to_owned())
}

fn take_pending_native_source(
    pending: &mut HashMap<String, PendingNativeSource>,
    handle: &str,
    now: Instant,
) -> Option<PendingNativeSource> {
    pending.retain(|_, source| source.expires_at > now);
    pending.remove(handle)
}

fn purge_pending_native_sources_older_than(
    pending: &mut HashMap<String, PendingNativeSource>,
    generation: u64,
) -> usize {
    let previous_len = pending.len();
    pending.retain(|_, source| source.source_generation >= generation);
    previous_len - pending.len()
}

fn exact_handoff_youtube_id<'a>(
    track: &Track,
    candidate: &'a Candidate,
    target_position: f64,
) -> Option<&'a str> {
    let id = candidate.id.strip_prefix("youtube:")?;
    let duration = track.duration_seconds?;
    (track.provider == "youtube"
        && track.provider_id == id
        && track.local_path.is_none()
        && track.asset_id.is_none()
        && track.playback_range.is_none()
        && track.version.as_deref().is_none_or(str::is_empty)
        && track.provenance["chapters"]
            .as_array()
            .is_none_or(Vec::is_empty)
        && candidate.provider == "youtube"
        && candidate.source.is_none()
        && candidate.chapters.as_ref().is_none_or(Vec::is_empty)
        && duration.is_finite()
        && (5.0..=86_400.0).contains(&duration)
        && target_position.is_finite()
        && target_position >= 0.0
        && target_position < duration
        && burrata_providers::acquisition::youtube_video_id(&track.source_url).as_deref()
            == Some(id)
        && burrata_providers::acquisition::youtube_video_id(&candidate.url).as_deref() == Some(id))
    .then_some(id)
}

/// Search can send already-inspected chapter labels as display metadata.
/// Apply them only after the resolver has selected the same whole video.
fn attach_search_chapters(track: &Track, candidate: &mut Candidate, duration: Option<f64>) {
    let hint = &track.provenance["searchPlaybackChapters"];
    let Some(video_id) = hint["videoId"].as_str() else {
        return;
    };
    if track.provider != "youtube"
        || track.playback_range.is_some()
        || track.provider_id != video_id
        || candidate.provider != "youtube"
        || candidate.id.strip_prefix("youtube:") != Some(video_id)
        || burrata_providers::acquisition::youtube_video_id(&track.source_url).as_deref()
            != Some(video_id)
        || burrata_providers::acquisition::youtube_video_id(&candidate.url).as_deref()
            != Some(video_id)
        || candidate.chapters.as_ref().is_some_and(|chapters| {
            chapters.iter().any(|chapter| {
                !chapter.title.trim().is_empty()
                    && !burrata_core::models::is_placeholder_chapter_title(&chapter.title)
            })
        })
    {
        return;
    }
    let Some(rows) = hint["chapters"].as_array().filter(|rows| rows.len() <= 200) else {
        return;
    };
    let duration = duration
        .or(candidate.duration_seconds)
        .filter(|value| value.is_finite() && *value > 0.);
    let mut chapters = rows
        .iter()
        .filter_map(|row| {
            let id = row["id"].as_str()?.trim();
            let title = row["title"].as_str()?.trim();
            let start = row["startTime"].as_f64()?;
            let end = row["endTime"].as_f64()?;
            if id.is_empty()
                || id.len() > 128
                || title.is_empty()
                || title.len() > 512
                || burrata_core::models::is_placeholder_chapter_title(title)
                || !start.is_finite()
                || !end.is_finite()
                || start < 0.
                || end <= start
                || duration.is_some_and(|duration| start >= duration || end > duration + 1.)
            {
                return None;
            }
            Some(Chapter {
                id: id.to_owned(),
                title: title.to_owned(),
                start_seconds: start,
                end_seconds: duration.map_or(end, |duration| end.min(duration)),
                confidence: "source_metadata_unverified".into(),
                suggested_track: None,
                suggestion_confidence: None,
            })
        })
        .collect::<Vec<_>>();
    if !chapters.is_empty() {
        chapters.sort_by(|left, right| left.start_seconds.total_cmp(&right.start_seconds));
        candidate.chapters = Some(chapters);
    }
}

fn handoff_stop_is_owned(expected: &str, current: Option<&str>) -> bool {
    current == Some(expected)
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayingTrackIdentification {
    pub track_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artwork_url: Option<String>,
    pub note: String,
    pub timing_anchor: Option<RecognitionTimingAnchor>,
    #[serde(skip)]
    pub detection_metadata: Option<burrata_providers::radio::RadioTrackMetadata>,
    #[serde(skip)]
    pub captured_audio_interval: Option<(f64, f64)>,
    #[serde(skip)]
    pub detection_source_identity:
        Option<burrata_providers::playing_track_detections::SourceIdentity>,
    #[serde(skip)]
    pub detection_source_epoch: Option<u64>,
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecognitionTimingAnchor {
    /// Shazam's reference-track offset for the first match, in seconds.
    pub shazam_match_offset_seconds: f64,
    /// Absolute player-clock position at the first captured PCM sample.
    pub captured_audio_start_position_seconds: f64,
    pub captured_audio_duration_seconds: f64,
    pub source_generation: u64,
    pub seek_serial: u64,
    pub track_id: String,
    pub entry_id: String,
}

#[derive(Debug, Clone, PartialEq)]
struct PersistedSessionKey {
    queue_revision: u64,
    index: usize,
    position_bits: u64,
    volume_bits: u64,
    repeat: String,
    shuffle: bool,
    finished: bool,
}

type BufferedAudioLease = Arc<dyn crate::host::BufferedAudioLease>;

struct Preloaded {
    handoff: PreloadHandoff,
    buffered_audio: Option<BufferedAudioLease>,
    preparation_trace: Option<burrata_providers::playback_sources::SourceTrace>,
    generation: u64,
    index: usize,
    entry: String,
    candidate: Option<Candidate>,
    quality: Value,
    duration: Option<f64>,
    steady_http_stream: bool,
    offset: f64,
    end: Option<f64>,
    loudness_status: crate::loudness_manager::LoudnessStatus,
    loudness_album_context: Option<crate::loudness::LoudnessResourceIdentity>,
    opus_decoder_capability: Option<ActiveOpusDecoderCapability>,
    crossfade_seconds: Option<u8>,
}

/// Identity of one speculative preparation. Queue position and generation alone
/// can be reused after pause/resume; the watch channel distinguishes its owner.
/// Observable state of the scheduled next-track preparation, exposed as
/// `nextPreparation` in the playback snapshot. Holds only sanitized facts.
#[derive(Clone, Debug)]
struct NextPreparationInfo {
    generation: u64,
    entry: String,
    track_id: String,
    status: &'static str,
    source: Option<Value>,
    ready_at_ms: Option<i64>,
    failure_reason: Option<String>,
}

impl NextPreparationInfo {
    fn to_value(&self) -> Value {
        json!({"trackId":self.track_id,"status":self.status,"source":self.source,
            "readyAt":self.ready_at_ms,"failureReason":self.failure_reason})
    }
}

#[derive(Clone)]
struct PreloadPreparationOwner {
    generation: u64,
    index: usize,
    entry: String,
    cancel: watch::Sender<bool>,
}

struct PendingManualFade {
    index: usize,
    entry: String,
    seconds: u8,
    preparation: PreloadResolution,
    claimed: Arc<AtomicBool>,
    replacement: Option<PlaybackSelection>,
}

enum ManualFadeKind {
    Next,
    TrackSelection,
}

impl PendingManualFade {
    fn start_fade(&self, output: &NativeOutput, generation: u64, preload: &Preloaded) {
        if preload.index == self.index
            && preload.entry == self.entry
            && preload.crossfade_seconds.is_some()
        {
            let _ = output.send(OutputCommand::FadeToPreload {
                generation,
                next_generation: preload.generation,
                seconds: self.seconds,
                claimed: self.claimed.clone(),
            });
        }
    }

    fn activate(self, state: &mut State) -> Option<Candidate> {
        self.claimed.store(true, Ordering::Release);
        if let Some(replacement) = self.replacement {
            replacement.activate(state, self.index, Some(self.entry), false)
        } else {
            state.index = self.index;
            state.recovery = 0;
            clear_current_source_failure(state);
            None
        }
    }
}

struct ViewPageCache {
    queue_revision: u64,
    library_revision: (i64, i64),
    offset: usize,
    count: usize,
    tracks: Vec<Track>,
}

type PlaybackViewLease = burrata_store::storage::playback_views::PlaybackViewLease;

// Bound the existing live Track-shell representation before allocating it.
// Retained queues use a compact enum below, so Undo and snapshots cannot multiply
// the large inline Track layout. Explicit-track payload limits remain separate.
const MAX_VIEW_LIVE_BYTES: usize = 192 * 1024 * 1024;
const MAX_VIEW_RECORD_BYTES: usize = 64 * 1024 * 1024;

fn view_live_bytes(mut ids: impl Iterator<Item = usize>, source_bytes: usize) -> Option<usize> {
    ids.try_fold(source_bytes.checked_mul(2)?, |total, id_bytes| {
        total
            .checked_add(std::mem::size_of::<Track>() + 512)?
            .checked_add(id_bytes)
    })
}

#[derive(Clone)]
enum QueueRecordTrack {
    View(String),
    Inline(Box<Track>),
}

impl QueueRecordTrack {
    fn hydrate(&mut self, store: &Store, manifest: Option<&String>) -> Result<&Track, String> {
        if let Self::View(id) = self {
            let manifest = manifest.ok_or("Saved playback manifest is missing")?;
            let mut tracks = load_view_tracks(store, manifest, std::slice::from_ref(id))?;
            let mut track = tracks.remove(0);
            let _ = burrata_providers::chapter_hydration::hydrate_chapter_range(&mut track);
            *self = Self::Inline(Box::new(track));
        }
        match self {
            Self::Inline(track) => Ok(track),
            Self::View(_) => unreachable!("saved playback view track was hydrated"),
        }
    }

    fn into_track(self) -> Track {
        match self {
            Self::View(id) => view_track_identity(id),
            Self::Inline(track) => *track,
        }
    }
}

fn view_record_bytes(
    queue: &[QueueRecordTrack],
    manifests: &HashMap<String, String>,
    sources: &HashMap<String, QueueSource>,
) -> usize {
    let identities = queue
        .iter()
        .map(|track| match track {
            QueueRecordTrack::View(id) => id.len() + 320,
            QueueRecordTrack::Inline(_) => 0,
        })
        .sum::<usize>();
    identities.saturating_add(
        manifests
            .keys()
            .filter_map(|entry| sources.get(entry))
            .map(|source| source.playlist_id.len() + source.occurrence_id.len() + 96)
            .sum::<usize>(),
    )
}

fn active_view_record_bytes(state: &State) -> usize {
    state
        .queue
        .iter()
        .zip(&state.entries)
        .filter(|(_, entry)| state.view_manifests.contains_key(*entry))
        .map(|(track, entry)| {
            track.id.len()
                + 320
                + state.queue_sources.get(entry).map_or(0, |source| {
                    source.playlist_id.len() + source.occurrence_id.len() + 96
                })
        })
        .sum()
}

fn retained_view_snapshot_bytes(state: &State) -> usize {
    state
        .queue_snapshots
        .iter()
        .map(|snapshot| {
            view_record_bytes(
                &snapshot.record.queue,
                &snapshot.record.view_manifests,
                &snapshot.record.queue_sources,
            )
        })
        .sum()
}

fn check_view_record_budget(state: &State) -> Result<(), String> {
    if active_view_record_bytes(state) > MAX_VIEW_RECORD_BYTES
        || retained_view_snapshot_bytes(state) > MAX_VIEW_RECORD_BYTES
    {
        return Err("This library queue exceeds the saved playback memory budget.".into());
    }
    Ok(())
}

// The logical queue retains every occurrence, but view metadata is fetched only
// for active/prepared tracks, visible pages and bounded sort-key batches.
fn view_track_identity(id: String) -> Track {
    Track {
        id,
        ..Default::default()
    }
}

fn view_tracks_at(state: &State, store: &Store, positions: &[usize]) -> Result<Vec<Track>, String> {
    let mut tracks = positions
        .iter()
        .map(|&index| {
            state
                .queue
                .get(index)
                .cloned()
                .ok_or_else(|| "Queue position is out of range".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut batches: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, &index) in positions.iter().enumerate() {
        if !state.hydrated_view_entries.contains(&state.entries[index]) {
            if let Some(manifest) = state.view_manifests.get(&state.entries[index]) {
                batches.entry(manifest).or_default().push(at);
            }
        }
    }
    for (manifest, slots) in batches {
        for batch in slots.chunks(200) {
            let ids: Vec<String> = batch.iter().map(|&at| tracks[at].id.clone()).collect();
            let loaded = load_view_tracks(store, manifest, &ids)?;
            for (&at, track) in batch.iter().zip(loaded) {
                tracks[at] = track;
            }
        }
    }
    Ok(tracks)
}

fn load_view_tracks(store: &Store, manifest: &str, ids: &[String]) -> Result<Vec<Track>, String> {
    let loaded = store
        .playback_view_tracks(manifest, ids)
        .map_err(|_| "This playback view is unavailable. Open the list again.".to_owned())?;
    if loaded.len() != ids.len() || loaded.iter().zip(ids).any(|(track, id)| track.id != *id) {
        return Err("Playback view changed its occurrence identities".into());
    }
    Ok(loaded)
}

fn hydrate_view_positions(
    state: &mut State,
    store: &Store,
    positions: &[usize],
) -> Result<(), String> {
    if state.view_manifests.is_empty() {
        return Ok(());
    }
    let loaded = view_tracks_at(state, store, positions)?;
    let keep: HashSet<String> = positions
        .iter()
        .map(|&index| state.entries[index].clone())
        .collect();
    for entry in state.hydrated_view_entries.difference(&keep) {
        if let Some(index) = state.entries.iter().position(|id| id == entry) {
            state.queue[index] = view_track_identity(state.queue[index].id.clone());
        }
    }
    state.hydrated_view_entries.clear();
    for (&index, track) in positions.iter().zip(loaded) {
        if state.view_manifests.contains_key(&state.entries[index]) {
            state.queue[index] = track;
            state
                .hydrated_view_entries
                .insert(state.entries[index].clone());
        }
    }
    Ok(())
}

/// Give the current queue entry its part of a full-album video, or take it away. Seeking, the end
/// of the song and the change to the next one then work as for a chapter.
fn set_section(state: &mut State, section: &Option<burrata_core::models::PlaybackRange>) {
    let index = state.index;
    let Some(queued) = state.queue.get_mut(index) else {
        return;
    };
    if queued.playback_range != *section {
        queued.playback_range = section.clone();
        state.queue_revision = state.queue_revision.wrapping_add(1);
    }
    state.duration_verified = section.is_some();
    if let Some(range) = section {
        state.duration = range.end_time - range.start_time;
    }
}

fn track_can_fade(track: &Track) -> bool {
    track.provider != "radio"
        && track.provider != "chapter"
        && !track.provenance["chapter"].is_object()
        && track.playback_range.is_none()
}

fn manual_fade_target_can_fade(
    state: &State,
    store: &Store,
    replacement: Option<&PlaybackSelection>,
    index: usize,
) -> bool {
    if let Some(selection) = replacement {
        return selection.tracks.get(index).is_some_and(track_can_fade);
    }
    view_tracks_at(state, store, &[index])
        .is_ok_and(|tracks| tracks.first().is_some_and(track_can_fade))
}

fn hydrate_view_snapshot(state: &State, store: &Store, value: &mut Value) {
    if state.view_manifests.is_empty() || !value["queue"].is_array() {
        return;
    }
    let start = value["queueOffset"].as_u64().unwrap_or(0) as usize;
    let count = value["queue"]
        .as_array()
        .map_or(0, Vec::len)
        .min(MAX_PLAYBACK_QUEUE_PAGE);
    let revision = store.playback_view_revision().ok();
    if let (Some(revision), Ok(cache)) = (revision, state.view_page_cache.lock()) {
        if let Some(page) = cache.as_ref().filter(|page| {
            page.queue_revision == state.queue_revision
                && page.library_revision == revision
                && page.offset == start
                && page.count == count
        }) {
            value["queue"] = state.display_queue(&page.tracks);
            return;
        }
    }
    let positions: Vec<_> = (start..start.saturating_add(count).min(state.queue.len())).collect();
    match view_tracks_at(state, store, &positions) {
        Ok(tracks) => {
            value["queue"] = state.display_queue(&tracks);
            let after = store.playback_view_revision().ok();
            if let (Some(revision), Ok(mut cache)) = (
                revision.filter(|_| revision == after),
                state.view_page_cache.lock(),
            ) {
                *cache = Some(ViewPageCache {
                    queue_revision: state.queue_revision,
                    library_revision: revision,
                    offset: start,
                    count,
                    tracks,
                });
            }
        }
        Err(_) => {
            value["queue"] = json!(positions
                .iter()
                .map(|&index| Track {
                    id: state.queue[index].id.clone(),
                    title: "Unavailable track".into(),
                    provider: "unavailable".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>());
        }
    }
}

fn restore_view_state(state: &mut State, saved: &Value, store: &Store) -> Result<(), String> {
    let refs: HashMap<String, String> = saved
        .get("queueManifestRefs")
        .map(|value| {
            serde_json::from_value(value.clone())
                .map_err(|_| "Saved playback manifests are invalid")
        })
        .transpose()?
        .unwrap_or_default();
    let mut leases = HashMap::new();
    for manifest in refs.values() {
        if !leases.contains_key(manifest) {
            leases.insert(
                manifest.clone(),
                store.lease_playback_view_manifest(manifest)?,
            );
        }
    }
    restore_state(state, saved)?;
    state.view_leases = leases;
    drop_unmarked_stations(state, store);
    if !state.queue.is_empty() && !state.view_manifests.is_empty() {
        let index = state.index;
        hydrate_view_positions(state, store, &[index])?;
        if state.status == "paused" {
            settle_restored_track_end(state);
            let current = state.index;
            if current != index {
                hydrate_view_positions(state, store, &[current])?;
            }
        }
        state.duration = state
            .track()
            .and_then(|track| track.duration_seconds)
            .unwrap_or(0.);
    }
    Ok(())
}

struct ViewSortScope {
    queue_revision: u64,
    current_index: usize,
    current_entry: String,
}

impl ViewSortScope {
    fn apply(self, state: &mut State, mut destinations: Vec<usize>) -> Result<(), String> {
        if state.queue_revision != self.queue_revision {
            return Err("Queue revision changed before sort".into());
        }
        if state.index != self.current_index
            || state.entries.get(state.index) != Some(&self.current_entry)
        {
            return Err("Current queue item changed before sort".into());
        }
        let start = self.current_index + 1;
        // Each swap moves one occurrence to its destination while retaining the
        // track and entry together, including any metadata hydrated since capture.
        for source in 0..destinations.len() {
            while destinations[source] != source {
                let destination = destinations[source];
                state.queue.swap(start + source, start + destination);
                state.entries.swap(start + source, start + destination);
                destinations.swap(source, destination);
            }
        }
        if state.unshuffled_entries.is_some() {
            state.unshuffled_entries = Some(state.entries.clone());
        }
        mark_queue_changed(state);
        Ok(())
    }
}

#[derive(Default)]
struct ViewSortBatch {
    positions: Vec<usize>,
    track_ids: Vec<String>,
}

struct ViewSortKeys {
    keys: Vec<(usize, Option<TrackSortValue>)>,
    batches: HashMap<String, ViewSortBatch>,
    // A concurrent queue replacement can release the state's manifest leases.
    leases: HashMap<String, Arc<PlaybackViewLease>>,
}

impl ViewSortKeys {
    fn capture(state: &State, field: &str) -> Option<(ViewSortScope, Self)> {
        let start = state.index.saturating_add(1).min(state.queue.len());
        if field == "sourceOrder" || state.queue.len() - start < 2 {
            return None;
        }
        let mut batches = HashMap::<_, ViewSortBatch>::new();
        let mut keys = Vec::with_capacity(state.queue.len() - start);
        for (offset, (track, entry)) in state.queue[start..]
            .iter()
            .zip(&state.entries[start..])
            .enumerate()
        {
            if let Some(manifest) = state
                .view_manifests
                .get(entry)
                .filter(|_| !state.hydrated_view_entries.contains(entry))
            {
                let batch = batches.entry(manifest).or_default();
                batch.positions.push(offset);
                batch.track_ids.push(track.id.clone());
                keys.push((offset, None));
            } else {
                keys.push((offset, track_sort_value(track, field)));
            }
        }
        let scope = ViewSortScope {
            queue_revision: state.queue_revision,
            current_index: state.index,
            current_entry: state.entries[state.index].clone(),
        };
        Some((
            scope,
            Self {
                keys,
                batches: batches
                    .into_iter()
                    .map(|(id, batch)| (id.clone(), batch))
                    .collect(),
                leases: state.view_leases.clone(),
            },
        ))
    }

    fn sort(
        self,
        store: &Store,
        field: &str,
        descending: bool,
        collator: &icu_collator::CollatorBorrowed<'static>,
    ) -> Result<Vec<usize>, String> {
        let Self {
            mut keys,
            batches,
            leases,
        } = self;
        for (manifest, batch) in batches {
            for (positions, ids) in batch.positions.chunks(200).zip(batch.track_ids.chunks(200)) {
                for (&offset, track) in positions
                    .iter()
                    .zip(load_view_tracks(store, &manifest, ids)?)
                {
                    keys[offset].1 = track_sort_value(&track, field);
                }
            }
        }
        drop(leases);
        keys.sort_by(|(_, left), (_, right)| {
            compare_sort_values(left.as_ref(), right.as_ref(), descending, collator)
        });
        let mut destinations = vec![0; keys.len()];
        for (destination, (source, _)) in keys.into_iter().enumerate() {
            destinations[source] = destination;
        }
        Ok(destinations)
    }
}

struct PlaybackSelection {
    manifest_id: Option<String>,
    manifest_lease: Option<Arc<PlaybackViewLease>>,
    manifest_shuffle: bool,
    tracks: Vec<Track>,
    candidate: Option<Candidate>,
    album_context: Option<crate::loudness::LoudnessResourceIdentity>,
    /// Display name of the list being started, when the caller knows it.
    context_name: Option<String>,
    /// Playlist entry of each track, parallel to `tracks` (or empty).
    sources: Vec<Option<QueueSource>>,
}

impl PlaybackSelection {
    fn activate(
        self,
        state: &mut State,
        index: usize,
        entry: Option<String>,
        candidate_only: bool,
    ) -> Option<Candidate> {
        if self.manifest_shuffle {
            state.shuffle = true;
        }
        let previous: HashSet<String> = state.entries.iter().cloned().collect();
        replace_play_queue_with_sources(state, self.tracks, index, &self.sources);
        if let Some(manifest) = self.manifest_id {
            if let Some(lease) = self.manifest_lease {
                state.view_leases.insert(manifest.clone(), lease);
            }
            for entry in &state.entries {
                if !previous.contains(entry) {
                    state.view_manifests.insert(entry.clone(), manifest.clone());
                }
            }
            state
                .hydrated_view_entries
                .insert(state.entries[state.index].clone());
        }
        state.queue_context_name = self.context_name;
        if let Some(entry) = entry {
            let replaced = std::mem::replace(&mut state.entries[state.index], entry.clone());
            if let Some(manifest) = state.view_manifests.remove(&replaced) {
                state.view_manifests.insert(entry.clone(), manifest);
            }
            if state.hydrated_view_entries.remove(&replaced) {
                state.hydrated_view_entries.insert(entry.clone());
            }
            if let Some(source) = state.queue_sources.remove(&replaced) {
                state.queue_sources.insert(entry.clone(), source);
            }
            if let Some(original) = state
                .unshuffled_entries
                .as_mut()
                .and_then(|order| order.iter_mut().find(|id| **id == replaced))
            {
                *original = entry;
            }
        }
        state.preview_source_entry = candidate_only.then(|| state.entries[state.index].clone());
        state.loudness_queue_contexts.clear();
        let count = state.queue.len();
        bind_loudness_context_to_queue_range(state, 0, count, self.album_context.as_ref());
        clear_playback_failures(state);
        state.recovery = 0;
        state.failed_occurrence_ids.clear();
        self.candidate
    }
}

fn preload_entry(state: &State, index: usize) -> Option<&String> {
    if let Some(request) = state
        .manual_fade
        .as_ref()
        .filter(|request| request.index == index && request.replacement.is_some())
    {
        return Some(&request.entry);
    }
    state.entries.get(index)
}

fn preload_preparation_is_current(state: &State, owner: &PreloadPreparationOwner) -> bool {
    state.generation == owner.generation
        && preload_entry(state, owner.index) == Some(&owner.entry)
        && state.status == "playing"
        && !*owner.cancel.borrow()
        && state
            .preload_cancel
            .as_ref()
            .is_some_and(|current| current.same_channel(&owner.cancel))
}

// Recheck at dispatch: a search can outlive a pause, seek or queue edit.
fn may_ask_for_next(state: &State, owner: &PreloadPreparationOwner, id: &str) -> bool {
    preload_preparation_is_current(state, owner)
        && state.manual_fade.is_none()
        && state.station.is_none()
        && state.crossfade_transition.is_none()
        && state.duration > 0.
        && (0.0..=30.0).contains(&(state.duration - state.position))
        && owner.index != state.index
        && directory_radio::next_on_its_own(&state, state.index, true) == Some(owner.index)
        && state
            .queue
            .get(owner.index)
            .is_some_and(|track| track.id == id)
}

/// Called under the ownership lock after asynchronous resolution. In particular,
/// a late failure cannot clear the replacement preparation's cancellation slot.
fn finish_preload_resolution<T>(
    state: &mut State,
    owner: &PreloadPreparationOwner,
    result: Result<T, String>,
) -> Option<T> {
    if !preload_preparation_is_current(state, owner) {
        return None;
    }
    match result {
        Ok(value) => Some(value),
        Err(_) => {
            state.preload_cancel = None;
            None
        }
    }
}

fn cancel_preload_state(state: &mut State) {
    state.next_preparation = None;
    if let Some(cancel) = state.preload_cancel.take() {
        cancel.send_replace(true);
    }
    if let Some(preload) = state.preload.take() {
        preload.handoff.withdraw();
    }
    cancel_pending_manual_fade(state);
}

fn cancel_pending_manual_fade(state: &mut State) {
    if let Some(request) = state.manual_fade.take() {
        request.claimed.store(true, Ordering::Release);
    }
}

fn invalidate_preload_for_settings_change(state: &mut State) -> Option<(u64, Option<u64>, bool)> {
    if !matches!(state.status.as_str(), "playing" | "paused")
        || state.crossfade_transition.is_some()
    {
        return None;
    }
    let abandoned = state.preload.as_ref().map(|preload| preload.generation);
    let result = (state.generation, abandoned, state.status == "playing");
    cancel_preload_state(state);
    Some(result)
}

fn fence_unresolved_preload_for_settings_change(state: &mut State, settings_changed: bool) -> bool {
    if settings_changed && state.preload.is_none() && state.preload_cancel.is_some() {
        cancel_preload_state(state);
        true
    } else {
        false
    }
}

fn apply_device_lost(state: &mut State, generation: u64, position: f64, reason: &str) -> bool {
    if state.generation != generation {
        return false;
    }
    // A pause was on its way: come back paused, not at full volume.
    if state.fading.take().is_some() {
        state.status = "paused".into();
    }
    // Output discarded its queued readers with the lost device. Retire their
    // service-side owner too, so reconnect can prepare the next occurrence again.
    cancel_preload_state(state);
    state.position = (position - state.offset).max(0.);
    state.output_ready = false;
    if state.status != "paused" {
        state.status = "buffering".into();
        state.message = format!("Audio output interrupted ({reason}); reconnecting…");
    } else {
        state.message = format!("Audio output interrupted ({reason}); reconnecting while paused…");
    }
    state.revision += 1;
    true
}

/// A stream that fails while its pause is still fading is not opened again,
/// which would sound at full volume: the song pauses where it was.
fn pause_instead_of_retry(state: &mut State) -> bool {
    if state.fading.take() != Some(state.generation) {
        return false;
    }
    state.status = "paused".into();
    state.message = "Paused".into();
    state.revision += 1;
    true
}

#[derive(Clone)]
struct NativeDecoderDiagnosticContext {
    resolution_id: String,
    native_operation_id: Option<String>,
    provider: String,
    generation: u64,
    request_started: Instant,
    decoder_started: Instant,
}

#[derive(Clone)]
struct NativeCrossfadeTransition {
    from_generation: u64,
    to_generation: u64,
    from_entry: String,
    to_entry: String,
    progress: f64,
}

/// A context replacement that dropped at least this many upcoming
/// occurrences offers Undo.
const QUEUE_UNDO_MIN_DROPPED: usize = 5;
const QUEUE_UNDO_TTL: Duration = Duration::from_secs(120);
const MAX_QUEUE_CONTEXT_NAME_CHARS: usize = 120;

/// The playlist entry a queue occurrence was started from. Entry notes follow
/// the occurrence id, so they survive playlist reorders.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueSource {
    playlist_id: String,
    occurrence_id: String,
}

const MAX_QUEUE_SOURCE_ID_CHARS: usize = 300;

/// `queueSources` of a play/queue command: one optional `{playlistId,
/// occurrenceId}` per track. Advisory metadata: anything malformed is dropped.
fn queue_sources_arg(value: Option<&Value>, track_count: usize) -> Vec<Option<QueueSource>> {
    let Some(items) = value
        .and_then(Value::as_array)
        .filter(|a| a.len() == track_count)
    else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| {
            serde_json::from_value::<QueueSource>(item.clone())
                .ok()
                .filter(|source| {
                    [&source.playlist_id, &source.occurrence_id]
                        .iter()
                        .all(|id| !id.is_empty() && id.chars().count() <= MAX_QUEUE_SOURCE_ID_CHARS)
                })
        })
        .collect()
}

/// Records sources for the entries starting at `start`, in order.
fn bind_queue_sources(state: &mut State, start: usize, sources: &[Option<QueueSource>]) {
    for (entry, source) in state.entries.iter().skip(start).zip(sources) {
        if let Some(source) = source {
            state.queue_sources.insert(entry.clone(), source.clone());
        }
    }
}

/// Everything needed to put a replaced queue back exactly.
#[derive(Clone)]
struct QueueUndo {
    token: String,
    created_at: Instant,
    dropped: usize,
    queue: Vec<QueueRecordTrack>,
    view_manifests: HashMap<String, String>,
    view_leases: HashMap<String, Arc<PlaybackViewLease>>,
    entries: Vec<String>,
    unshuffled_entries: Option<Vec<String>>,
    loudness_queue_contexts: HashMap<String, crate::loudness::LoudnessResourceIdentity>,
    user_queued_entries: HashSet<String>,
    queue_sources: HashMap<String, QueueSource>,
    queue_context_name: Option<String>,
    index: usize,
    position: f64,
}

/// A durable, multi-use copy of the whole queue for automation harnesses.
/// Unlike `QueueUndo` it is never consumed and does not expire; only the most
/// recent `MAX_QUEUE_SNAPSHOTS` are kept, in memory.
#[derive(Clone)]
struct QueueSnapshot {
    id: String,
    created_at_ms: u64,
    paused: bool,
    shuffle: bool,
    repeat: String,
    record: QueueUndo,
}

const MAX_QUEUE_SNAPSHOTS: usize = 5;

struct QueueAdditionUndo {
    token: String,
    created_at: Instant,
    entries: HashSet<String>,
}

fn queue_context_name(value: Option<&Value>) -> Option<String> {
    let name = value?.as_str()?.trim();
    (!name.is_empty() && !name.chars().any(char::is_control))
        .then(|| name.chars().take(MAX_QUEUE_CONTEXT_NAME_CHARS).collect())
}

struct State {
    view_page_cache: Mutex<Option<ViewPageCache>>,
    hydrated_view_entries: HashSet<String>,
    revision: u64,
    generation: u64,
    generation_counter: u64,
    status: String,
    natural_queue_end: bool,
    pause_after_entry_id: Option<String>,
    display_artists: HashMap<String, burrata_providers::youtube_display_resolver::Resolution>,
    queue: Vec<Track>,
    view_manifests: HashMap<String, String>,
    view_leases: HashMap<String, Arc<PlaybackViewLease>>,
    entries: Vec<String>,
    unshuffled_entries: Option<Vec<String>>,
    loudness_queue_contexts: HashMap<String, crate::loudness::LoudnessResourceIdentity>,
    /// Occurrences the user added with Play next / Add to queue. Every other
    /// occurrence came from the list that started playback (its context).
    user_queued_entries: HashSet<String>,
    /// Playlist entry each occurrence was started from (occurrence id keyed).
    queue_sources: HashMap<String, QueueSource>,
    /// Display name of the list that started playback, when known.
    queue_context_name: Option<String>,
    /// The queue a large context replacement discarded, for one Undo.
    queue_undo: Option<QueueUndo>,
    queue_addition_undo: Option<QueueAdditionUndo>,
    queue_snapshots: Vec<QueueSnapshot>,
    queue_revision: u64,
    published_queue_revision: Option<u64>,
    persisted_queue_revision: Option<u64>,
    /// What happened to a saved queue that could not be read whole, for diagnostics.
    saved_queue_note: Option<Value>,
    persisted_session: Option<PersistedSessionKey>,
    index: usize,
    position: f64,
    duration: f64,
    duration_verified: bool,
    crossfade_transition: Option<NativeCrossfadeTransition>,
    /// The generation that is fading out towards a pause.
    fading: Option<u64>,
    volume: f64,
    repeat: String,
    shuffle: bool,
    candidate: Option<Candidate>,
    explicit_source: bool,
    preview_source_entry: Option<String>,
    quality: Value,
    loudness_status: crate::loudness_manager::LoudnessStatus,
    /// Exact configured decoder bytes/path authorized for this active source.
    /// Refresh/adoption can reuse it without falling back to mutable PATH.
    opus_decoder_capability: Option<ActiveOpusDecoderCapability>,
    decoder_diagnostics: Option<DecoderDiagnostics>,
    last_buffering: Option<Value>,
    last_recovery: Option<Value>,
    artwork_cache: Option<(String, String)>,
    /// (track id, cached file path) of a media-server cover; `None` path is a known miss.
    server_artwork: Option<(String, Option<String>)>,
    message: String,
    session: String,
    recorded: bool,
    offset: f64,
    end: Option<f64>,
    cancel: Option<watch::Sender<bool>>,
    buffered_audio: Option<BufferedAudioLease>,
    station: Option<RadioStation>,
    /// The owner's tune: its queue occurrence, the trusted station, and until when a stopped
    /// tune may be taken up again.
    directory_tune: Option<(String, RadioStation, Instant)>,
    /// The occurrence the owner asked to hear. A station that is not saved is opened for this
    /// one only; without it the row stays selected and paused. Kept while it sounds, so that a
    /// dropped stream reconnects.
    play_intent: Option<String>,
    /// For telling a station the owner has saved from one they have not.
    store: Option<Arc<Store>>,
    /// The station addresses a source was resolved to.
    #[cfg(test)]
    sources: Vec<String>,
    /// The occurrences a source was opened for.
    #[cfg(test)]
    opened: Vec<String>,
    steady_http_stream: bool,
    radio_delay_seconds: u8,
    radio_now: Value,
    /// Generation and song clock (see `radio_song_clock`), `Null` when no lyrics follow it.
    radio_lyrics: (u64, Value),
    radio_last_report: Option<Instant>,
    radio_hidden: Value,
    /// Occurrence whose cover lookup was already started (once per song).
    radio_art_lookup: Option<String>,
    radio_history: Vec<Value>,
    radio_queue_history: Vec<Value>,
    radio_occurrence_id: Option<String>,
    radio_metadata_identity: Option<burrata_providers::radio::RadioTrackMetadata>,
    last_saved: Instant,
    last_local_storage_failure: Option<Value>,
    last_source_failure: Option<Value>,
    last_skipped_track_failure: Option<Value>,
    failure_attempt_generation: Option<u64>,
    playback_startup_evidence: burrata_core::playback_failure::PlaybackStartupEvidence,
    failure_provider_attempts: Vec<burrata_core::playback_failure::ProviderAttemptSummary>,
    recent_track_failures: Vec<Value>,
    handoff_id: Option<String>,
    pause_when_ready: bool,
    seek_serial: u64,
    pending_seek_generation: Option<u64>,
    seek_watchdog_epoch: u64,
    recovery: u8,
    startup_budget: Duration,
    recovery_deadline: Option<Instant>,
    recovered_audio_since: Option<(Instant, f64)>,
    healthy_output_since: Option<(Instant, f64, u64)>,
    recent_stall: Option<(String, String, Instant)>,
    recurring_source_swaps: u8,
    failed_recurring_candidates: Vec<(String, String)>,
    /// One bounded startup rescue per queue occurrence: before first audio, a
    /// failed source resolution retries the remaining sources instead of
    /// skipping the recording.
    startup_source_rescue: bool,
    startup_rescue_generation: Option<u64>,
    recorded_acquisition_attempted: Arc<std::sync::atomic::AtomicBool>,
    startup_primary_deadline: Arc<std::sync::OnceLock<tokio::time::Instant>>,
    startup_failed_sources: Vec<(String, String)>,
    replace_source_on_recovery: bool,
    bypass_failed_local: bool,
    recovery_failure_generation: Option<u64>,
    failed_occurrence_ids: HashSet<String>,
    request_started: Instant,
    first_audio_ms: Option<u64>,
    source_ready_ms: Option<u64>,
    seek_requested: Option<Instant>,
    seek_first_audio_ms: Option<u64>,
    queued_intent_epoch: u64,
    queued_operation_id: Option<String>,
    operation_id: Option<String>,
    failure_skip_origin: Option<String>,
    operation_kind: Option<String>,
    operation_received_at: Option<Instant>,
    operation_client_started_at_ms: Option<u64>,
    operation_click_to_ipc_ms: Option<u64>,
    operation_command_bytes: Option<usize>,
    operation_source_ready_ms: Option<u64>,
    operation_first_audio_ms: Option<u64>,
    seek_operation_id: Option<String>,
    seek_operation_received_at: Option<Instant>,
    seek_client_started_at_ms: Option<u64>,
    seek_click_to_ipc_ms: Option<u64>,
    seek_command_bytes: Option<usize>,
    seek_operation_first_audio_ms: Option<u64>,
    buffering_count: u64,
    output_ready: bool,
    preload: Option<Preloaded>,
    preload_cancel: Option<watch::Sender<bool>>,
    next_preparation: Option<NextPreparationInfo>,
    manual_fade: Option<PendingManualFade>,
    native_decoder_diagnostic: Option<NativeDecoderDiagnosticContext>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            revision: 0,
            generation: 0,
            generation_counter: 0,
            status: "idle".into(),
            natural_queue_end: false,
            pause_after_entry_id: None,
            view_manifests: HashMap::new(),
            view_leases: HashMap::new(),
            hydrated_view_entries: HashSet::new(),
            view_page_cache: Mutex::new(None),
            display_artists: Default::default(),
            queue: vec![],
            entries: vec![],
            unshuffled_entries: None,
            loudness_queue_contexts: HashMap::new(),
            user_queued_entries: HashSet::new(),
            queue_sources: HashMap::new(),
            queue_context_name: None,
            queue_undo: None,
            queue_addition_undo: None,
            queue_snapshots: Vec::new(),
            queue_revision: 0,
            published_queue_revision: None,
            persisted_queue_revision: None,
            saved_queue_note: None,
            persisted_session: None,
            index: 0,
            position: 0.,
            duration: 0.,
            duration_verified: false,
            crossfade_transition: None,
            fading: None,
            volume: 0.8,
            repeat: "off".into(),
            shuffle: false,
            candidate: None,
            explicit_source: false,
            preview_source_entry: None,
            quality: json!({}),
            loudness_status: crate::loudness_manager::LoudnessStatus::off(),
            opus_decoder_capability: None,
            decoder_diagnostics: None,
            last_buffering: None,
            last_recovery: None,
            artwork_cache: None,
            server_artwork: None,
            message: String::new(),
            session: String::new(),
            recorded: false,
            offset: 0.,
            end: None,
            cancel: None,
            buffered_audio: None,
            station: None,
            directory_tune: None,
            play_intent: None,
            store: None,
            #[cfg(test)]
            sources: Vec::new(),
            #[cfg(test)]
            opened: Vec::new(),
            steady_http_stream: false,
            radio_delay_seconds: 0,
            radio_now: Value::Null,
            radio_lyrics: (0, Value::Null),
            radio_last_report: None,
            radio_hidden: Value::Null,
            radio_art_lookup: None,
            radio_history: vec![],
            radio_queue_history: vec![],
            radio_occurrence_id: None,
            radio_metadata_identity: None,
            last_saved: Instant::now(),
            last_local_storage_failure: None,
            last_source_failure: None,
            last_skipped_track_failure: None,
            failure_attempt_generation: None,
            playback_startup_evidence: Default::default(),
            failure_provider_attempts: Vec::new(),
            recent_track_failures: Vec::new(),
            handoff_id: None,
            pause_when_ready: false,
            seek_serial: 0,
            pending_seek_generation: None,
            seek_watchdog_epoch: 0,
            recovery: 0,
            startup_budget: burrata_providers::playback_sources::playback_resolution_deadline(),
            recovery_deadline: None,
            recovered_audio_since: None,
            healthy_output_since: None,
            recent_stall: None,
            recurring_source_swaps: 0,
            failed_recurring_candidates: Vec::new(),
            startup_source_rescue: false,
            startup_rescue_generation: None,
            recorded_acquisition_attempted: Default::default(),
            startup_primary_deadline: Default::default(),
            startup_failed_sources: Vec::new(),
            replace_source_on_recovery: false,
            bypass_failed_local: false,
            recovery_failure_generation: None,
            failed_occurrence_ids: HashSet::new(),
            request_started: Instant::now(),
            first_audio_ms: None,
            source_ready_ms: None,
            seek_requested: None,
            seek_first_audio_ms: None,
            queued_intent_epoch: 0,
            queued_operation_id: None,
            operation_id: None,
            failure_skip_origin: None,
            operation_kind: None,
            operation_received_at: None,
            operation_client_started_at_ms: None,
            operation_click_to_ipc_ms: None,
            operation_command_bytes: None,
            operation_source_ready_ms: None,
            operation_first_audio_ms: None,
            seek_operation_id: None,
            seek_operation_received_at: None,
            seek_client_started_at_ms: None,
            seek_click_to_ipc_ms: None,
            seek_command_bytes: None,
            seek_operation_first_audio_ms: None,
            buffering_count: 0,
            output_ready: false,
            preload: None,
            preload_cancel: None,
            next_preparation: None,
            manual_fade: None,
            native_decoder_diagnostic: None,
        }
    }
}
impl State {
    /// A state that will play: it has to know which stations are saved.
    fn for_store(store: &Arc<Store>) -> Self {
        Self {
            store: Some(store.clone()),
            ..Self::default()
        }
    }

    fn overlay(
        &mut self,
        target: &burrata_providers::youtube_display_resolver::Target,
        resolution: &burrata_providers::youtube_display_resolver::Resolution,
    ) -> bool {
        use burrata_providers::youtube_display_resolver as resolver;
        let key = resolver::cache_key(target);
        if self.display_artists.get(&key) == Some(resolution)
            || !self.queue.iter().any(|row| {
                row.id == target.id
                    && resolver::wants_display_artist(row)
                    && resolver::cache_key(&resolver::target_of(row)) == key
            })
        {
            return false;
        }
        // Bound retained results across queue replacements.
        if self.display_artists.len() >= 1000 {
            self.display_artists.clear();
        }
        self.display_artists.insert(key, resolution.clone());
        true
    }

    fn display_track<'a>(&self, row: &'a Track) -> std::borrow::Cow<'a, Track> {
        use burrata_providers::youtube_display_resolver as resolver;
        let mut view = std::borrow::Cow::Borrowed(row);
        if !self.display_artists.is_empty() && resolver::wants_display_artist(row) {
            if let Some(result) = self
                .display_artists
                .get(&resolver::cache_key(&resolver::target_of(row)))
            {
                resolver::apply_resolution(view.to_mut(), result);
            }
        }
        view
    }

    fn display_queue(&self, rows: &[Track]) -> Value {
        if self.display_artists.is_empty() {
            return json!(rows);
        }
        Value::Array(
            rows.iter()
                .map(|row| json!(self.display_track(row)))
                .collect(),
        )
    }

    fn pause_after_current(&self) -> bool {
        self.pause_after_entry_id
            .as_ref()
            .is_some_and(|entry| self.entries.get(self.index) == Some(entry))
    }

    /// The current entry's end is to leave the next one paused: marked so, or
    /// a pause was asked for and is still fading.
    fn pause_at_end(&self) -> bool {
        self.pause_after_current() || self.fading == Some(self.generation)
    }

    fn clear_current_marker(&mut self) {
        if self.pause_after_current() {
            self.pause_after_entry_id = None;
        }
    }

    // Called under the state and command locks. Withdraw a ready successor
    // synchronously before acknowledging the marker, even when the output
    // worker is still processing the preload command. The returned generation
    // only needs off-thread cleanup.
    fn set_pause_after(&mut self, command: &Value) -> Result<Option<u64>, String> {
        // "Current" is stricter than a specific queue target. After a
        // repeat-all wrap the old current ID is still a valid upcoming ID.
        if let Some(expected) = command.get("expectedEntryId") {
            let expected = expected.as_str().ok_or("Invalid expected queue entry ID")?;
            if self.entries.get(self.index).map(String::as_str) != Some(expected)
                || command["entryId"].as_str() != Some(expected)
            {
                return Err("The current queue entry changed".into());
            }
        }
        let entry = match command.get("entryId") {
            Some(Value::Null) => {
                self.pause_after_entry_id = None;
                return Ok(None);
            }
            Some(Value::String(id)) if !id.trim().is_empty() => id,
            _ => return Err("Pause after requires a queue entry ID or null".into()),
        };
        let index = self
            .entries
            .iter()
            .position(|e| e == entry)
            .filter(|i| *i >= self.index)
            .ok_or("Choose a current or upcoming queue entry")?;
        let track = self.queue.get(index).ok_or("Queue entry is unavailable")?;
        if matches!(
            track.provider.as_str(),
            "radio" | "radioparadise" | "internet-radio"
        ) || (track.provider.is_empty() && track.id.starts_with("radio:"))
            || (index == self.index && self.station.is_some())
        {
            return Err("Live stations have no track end".into());
        }
        let mut withdrawn = None;
        if index == self.index {
            if matches!(self.status.as_str(), "ended" | "failed")
                || self.manual_fade.is_some()
                || self
                    .crossfade_transition
                    .as_ref()
                    .is_some_and(|fade| fade.from_generation == self.generation)
            {
                return Err("Playback has already moved on".into());
            }
            if let Some(preload) = &self.preload {
                if !preload.handoff.withdraw() {
                    return Err("Playback has already moved on".into());
                }
                withdrawn = Some(preload.generation);
            }
            cancel_preload_state(self);
        }
        self.pause_after_entry_id = Some(entry.clone());
        Ok(withdrawn)
    }

    fn resume_target(&self) -> (f64, bool, bool) {
        let finished = self.status == "ended";
        (
            if finished { 0. } else { self.position },
            self.output_ready && !finished,
            !finished,
        )
    }
    /// The user wants sound: it plays, or it will as soon as loading ends.
    /// `paused` also covers loading, which hosts must not take for a pause.
    fn play_when_ready(&self) -> bool {
        match self.status.as_str() {
            "playing" => true,
            "resolving" | "buffering" => !self.pause_when_ready,
            _ => false,
        }
    }
    fn track(&self) -> Option<&Track> {
        self.queue.get(self.index)
    }
    /// The cached media-server cover for the current Jellyfin/Subsonic track.
    fn server_cover_for_current(&self) -> Option<&str> {
        let track = self.track()?;
        let (id, path) = self.server_artwork.as_ref()?;
        (id == &track.id).then_some(path.as_deref()).flatten()
    }
    fn hydrate_selected_chapter_for_start(&mut self) -> Option<Track> {
        let mut track = self.track()?.clone();
        if burrata_providers::chapter_hydration::hydrate_chapter_range(&mut track).is_ok()
            && track.provenance["chapter"].is_object()
        {
            self.queue[self.index].playback_range = track.playback_range.clone();
            self.queue[self.index].duration_seconds = track.duration_seconds;
        }
        Some(track)
    }
    /// The song clock of the radio song on screen, while it is that song.
    fn radio_song_clock(&self) -> Option<Value> {
        let (generation, clock) = &self.radio_lyrics;
        let names = |value: &Value| {
            Some((
                value["artist"].as_str()?.to_owned(),
                value["title"].as_str()?.to_owned(),
            ))
        };
        let ((artist, title), (shown_artist, shown_title)) =
            (names(clock)?, names(&self.radio_now)?);
        let shown = &self.radio_now["metadata"]["identifiers"];
        if *generation != self.generation
            || ["shazamId", "isrc"]
                .iter()
                .any(|&field| shown[field].is_string() && shown[field] != clock[field])
            || !burrata_providers::radio::same_radio_recording(
                (&artist, &title),
                (&shown_artist, &shown_title),
            )
        {
            return None;
        }
        let mut clock = clock.clone();
        if self.status != "playing" {
            clock["clock"] = Value::Null;
        }
        Some(clock)
    }
    fn snapshot(&self, native: bool, queue: bool) -> Value {
        let operation_trace = [
            Some(json!({"phase":"ipc_received","atMs":0}))
                .filter(|_| self.operation_received_at.is_some()),
            self.operation_source_ready_ms
                .map(|at| json!({"phase":"source_ready","atMs":at})),
            self.operation_first_audio_ms
                .map(|at| json!({"phase":"first_audio","atMs":at})),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let seek_trace = [
            Some(json!({"phase":"ipc_received","atMs":0}))
                .filter(|_| self.seek_operation_received_at.is_some()),
            self.seek_operation_first_audio_ms
                .map(|at| json!({"phase":"first_audio","atMs":at})),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let mut value = json!({"engine":if native{"native"}else{"webview"},"revision":self.revision,"queueRevision":self.queue_revision,"queuedOperationId":self.queued_operation_id,"generation":self.generation,"status":self.status,"trackId":self.track().map(|t|&t.id),"track":self.track().map(|row|self.display_track(row)),"entryId":self.entries.get(self.index),"candidate":self.candidate,"currentIndex":if self.queue.is_empty(){-1}else{self.index as i64},"position":self.position,"duration":self.duration,"volume":self.volume,"repeat":self.repeat,"shuffle":self.shuffle,"paused":self.status!="playing","playWhenReady":self.play_when_ready(),"canSeek":self.station.is_none()&&self.duration>0.,"canVolume":true,"playerMessage":self.message,"quality":self.quality,"loudnessNormalization":self.loudness_status,"chapter":self.chapter(),"radioNowPlaying":self.radio_now,"radioHistory":self.radio_history,"radioQueueHistory":self.radio_queue_history,"radioSessionId":if self.station.is_some(){Some(self.session.as_str())}else{None},"radioOccurrenceId":self.radio_occurrence_id,"seekSerial":self.seek_serial,"previewKind":"native","diagnostics":{"firstAudioMs":self.first_audio_ms,"sourceReadyMs":self.source_ready_ms,"seekFirstAudioMs":self.seek_first_audio_ms,"operationId":self.operation_id,"operationKind":self.operation_kind,"operationTrace":operation_trace,"clientStartedAtMs":self.operation_client_started_at_ms,"clickToIpcMs":self.operation_click_to_ipc_ms,"commandSerializedBytes":self.operation_command_bytes,"seekOperationId":self.seek_operation_id,"seekTrace":seek_trace,"seekClientStartedAtMs":self.seek_client_started_at_ms,"seekClickToIpcMs":self.seek_click_to_ipc_ms,"seekCommandSerializedBytes":self.seek_command_bytes,"seekOperationFirstAudioMs":self.seek_operation_first_audio_ms,"recoveryCount":self.recovery,"bufferingCount":self.buffering_count,"decoder":self.decoder_diagnostics,"lastBuffering":self.last_buffering,"lastRecovery":self.last_recovery,"lastLocalStorageFailure":self.last_local_storage_failure,"lastSourceFailure":self.last_source_failure,"lastSkippedTrackFailure":self.last_skipped_track_failure,"output":crate::output_buffer::status()}});
        if let Some(note) = &self.saved_queue_note {
            value["diagnostics"]["savedQueue"] = note.clone();
        }
        if let Some(generation) = self.startup_rescue_generation {
            value["diagnostics"]["startupRescueGeneration"] = json!(generation);
        }
        value["pauseAfterEntryId"] = json!(self.pause_after_entry_id);
        value["fading"] = json!(self.status == "playing" && self.fading == Some(self.generation));
        value["transition"] = self.crossfade_transition.as_ref().filter(|transition| self.generation == transition.to_generation).map_or(Value::Null, |transition| json!({
            "fromEntryId":transition.from_entry,"toEntryId":transition.to_entry,"progress":transition.progress
        }));
        value["pendingSelectionTrackId"] = json!(self.manual_fade.as_ref().and_then(|request| {
            request
                .replacement
                .as_ref()
                .map_or(&self.queue, |selection| &selection.tracks)
                .get(request.index)
                .map(|track| &track.id)
        }));
        value["handoffId"] = self
            .handoff_id
            .as_ref()
            .map_or(Value::Null, |handoff_id| json!(handoff_id));
        value["naturalQueueEnd"] = json!(self.natural_queue_end);
        value["queueSource"] = self
            .entries
            .get(self.index)
            .and_then(|entry| self.queue_sources.get(entry))
            .map_or(Value::Null, |source| json!(source));
        value["nextPreparation"] = self
            .next_preparation
            .as_ref()
            .filter(|info| info.generation == self.generation)
            .map_or(Value::Null, NextPreparationInfo::to_value);
        value["failure"] = if self.status == "failed" {
            let mut failure = burrata_core::playback_failure::classify(&self.message);
            if self.failure_attempt_generation == Some(self.generation) {
                failure.provider_attempts = self
                    .failure_provider_attempts
                    .iter()
                    .take(32)
                    .cloned()
                    .collect();
            }
            json!(failure)
        } else {
            Value::Null
        };
        value["diagnostics"]["startupTimeoutSeconds"] = json!(self.startup_budget.as_secs());
        value["queueTotal"] = json!(self.queue.len());
        if let Some(clock) = self.radio_song_clock() {
            value["radioLyrics"] = clock;
        }
        if let Some(title) = self.radio_now["title"].as_str() {
            value["track"]["title"] = json!(title);
            value["track"]["artist"] = self.radio_now["artist"].clone();
            if let Some(art) = self.radio_now["metadata"]["artworkUrl"].as_str() {
                value["track"]["artworkUrl"] = json!(art);
            }
        }
        if value["track"].is_object() {
            if value["track"]["artworkUrl"]
                .as_str()
                .is_none_or(str::is_empty)
            {
                let art = self.candidate.as_ref().and_then(|candidate| {
                    candidate
                        .artwork_url
                        .as_ref()
                        .filter(|url| !url.trim().is_empty())
                        .cloned()
                        .or_else(|| {
                            let video_id = (candidate.provider == "youtube")
                                .then(|| {
                                    burrata_providers::acquisition::youtube_video_id(&candidate.url)
                                })
                                .flatten()?;
                            (candidate.id.strip_prefix("youtube:") == Some(video_id.as_str()))
                                .then(|| format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"))
                        })
                });
                if let Some(art) = art {
                    value["track"]["artworkUrl"] = json!(art);
                }
            }
            if let Some((url, path)) = &self.artwork_cache {
                if value["track"]["artworkUrl"].as_str() == Some(url.as_str()) {
                    value["track"]["artworkFilePath"] = json!(path);
                }
            }
            if let Some(path) = self.server_cover_for_current() {
                if value["track"]["artworkUrl"]
                    .as_str()
                    .is_none_or(str::is_empty)
                {
                    let url = url::Url::from_file_path(path)
                        .map_or_else(|_| path.to_owned(), |url| url.to_string());
                    value["track"]["artworkUrl"] = json!(url);
                    value["track"]["artworkFilePath"] = json!(path);
                }
            }
        }
        if queue {
            let count = if self.view_manifests.is_empty() {
                self.queue.len()
            } else {
                self.queue.len().min(50)
            };
            value["queue"] = self.display_queue(&self.queue[..count]);
            value["queueEntryIds"] = json!(self.entries[..count]);
            if !self.view_manifests.is_empty() {
                value["queueOffset"] = json!(0);
                value["queueLimit"] = json!(50);
                value["queueHasMore"] = json!(count < self.queue.len());
            }
            value["queueLoudnessContexts"] = json!(self.loudness_queue_contexts);
            value["queueUserQueuedEntryIds"] = json!(self.user_queued_entry_ids());
            if self.view_manifests.is_empty() {
                value["queueSources"] = json!(self.queue_sources);
            } else {
                let visible: HashSet<&str> =
                    self.entries[..count].iter().map(String::as_str).collect();
                value["queueSources"] = json!(self
                    .queue_sources
                    .iter()
                    .filter(|(entry, _)| visible.contains(entry.as_str()))
                    .collect::<HashMap<_, _>>());
            }
            value["queueContextName"] = json!(self.queue_context_name);
        }
        value["queueUndo"] = self
            .queue_addition_undo
            .as_ref()
            .filter(|undo| undo.created_at.elapsed() < QUEUE_UNDO_TTL)
            .map(|undo| json!({"token":undo.token,"addedCount":undo.entries.len()}))
            .unwrap_or_else(|| self.queue_undo.as_ref()
            .filter(|undo| undo.created_at.elapsed() < QUEUE_UNDO_TTL)
            .map_or(Value::Null, |undo| {
                json!({"token":undo.token,"droppedCount":undo.dropped,"contextName":undo.queue_context_name})
            }));
        value
    }

    /// User-queued occurrence IDs in queue order.
    fn user_queued_entry_ids(&self) -> Vec<&String> {
        self.entries
            .iter()
            .filter(|id| self.user_queued_entries.contains(*id))
            .collect()
    }

    fn queue_checkpoint_value(&self) -> Value {
        let mut entry_ids = Vec::with_capacity(self.entries.len());
        let tracks: Vec<Value> = self
            .queue
            .iter()
            .zip(&self.entries)
            .filter(|(track, _)| !directory_radio::temporary(track))
            .map(|(track, entry)| {
                entry_ids.push(entry);
                if self.view_manifests.contains_key(entry) {
                    json!({"id": track.id})
                } else {
                    json!(track)
                }
            })
            .collect();
        let mut queue = json!({
            "tracks": tracks,
            "entryIds": entry_ids,
            "queueRevision": self.queue_revision,
            "queueLoudnessContexts": self.loudness_queue_contexts,
        });
        if !self.view_manifests.is_empty() {
            queue["queueManifestRefs"] = json!(self.view_manifests);
        }
        if let Some(order) = &self.unshuffled_entries {
            queue["unshuffledEntryIds"] = if entry_ids.len() == self.entries.len() {
                json!(order)
            } else {
                let kept: HashSet<_> = entry_ids.into_iter().collect();
                json!(order
                    .iter()
                    .filter(|entry| kept.contains(entry))
                    .collect::<Vec<_>>())
            };
        }
        if !self.user_queued_entries.is_empty() {
            queue["userQueuedEntryIds"] = json!(self.user_queued_entry_ids());
        }
        if !self.queue_sources.is_empty() {
            queue["queueSources"] = json!(self.queue_sources);
        }
        if let Some(name) = &self.queue_context_name {
            queue["contextName"] = json!(name);
        }
        queue
    }

    fn backup_checkpoint_values(&self) -> (Value, Value) {
        let queue = self.queue_checkpoint_value();
        let session = self.checkpoint_session();
        (queue, session)
    }
    /// Explicit status/MCP queries include the bounded history. Routine snapshots
    /// never construct it, so emit/watch/control pulses cannot clone or serialize it.
    fn snapshot_with_failure_history(&self, native: bool, queue: bool) -> Value {
        let mut value = self.snapshot(native, queue);
        value["diagnostics"]["recentTrackFailures"] = json!(self.recent_track_failures);
        value
    }
    fn snapshot_page(&self, native: bool, offset: usize, limit: usize) -> Value {
        let limit = limit.clamp(1, MAX_PLAYBACK_QUEUE_PAGE);
        let start = offset.min(self.queue.len());
        let end = start.saturating_add(limit).min(self.queue.len());
        let mut value = self.snapshot_with_failure_history(native, false);
        value["queue"] = self.display_queue(&self.queue[start..end]);
        value["queueEntryIds"] = json!(self.entries[start..end]);
        let page_entries: HashSet<&str> = self.entries[start..end]
            .iter()
            .map(String::as_str)
            .collect();
        let page_contexts: HashMap<&str, &crate::loudness::LoudnessResourceIdentity> = self
            .loudness_queue_contexts
            .iter()
            .filter(|(entry_id, _)| page_entries.contains(entry_id.as_str()))
            .map(|(entry_id, resource)| (entry_id.as_str(), resource))
            .collect();
        value["queueLoudnessContexts"] = json!(page_contexts);
        value["queueSources"] = json!(self
            .queue_sources
            .iter()
            .filter(|(entry_id, _)| page_entries.contains(entry_id.as_str()))
            .collect::<HashMap<_, _>>());
        // Next up: the page's user-queued occurrences (always present).
        value["queueUserQueuedEntryIds"] = json!(self.entries[start..end]
            .iter()
            .filter(|entry| self.user_queued_entries.contains(*entry))
            .collect::<Vec<_>>());
        value["queueTotal"] = json!(self.queue.len());
        value["queueOffset"] = json!(start);
        value["queueLimit"] = json!(limit);
        value["queueHasMore"] = json!(end < self.queue.len());
        value
    }

    fn automation_start_receipt(&self, native: bool, started: &Value) -> Result<Value, String> {
        let page = self.snapshot_page(native, 0, 50);
        if !automation_start_still_owned(started, &page, self.failure_skip_origin.as_deref()) {
            return Err("Playback request was superseded".into());
        }
        Ok(page)
    }

    fn chapter(&self) -> Value {
        self.chapter_at(self.position)
    }

    fn chapter_at(&self, position: f64) -> Value {
        if let Some(r) = self.track().and_then(|t| t.playback_range.as_ref()) {
            return json!({"title":self.track().map(|t|t.title.as_str()),"startSeconds":r.start_time,"endSeconds":r.end_time});
        }
        self.candidate
            .as_ref()
            .and_then(|c| c.chapters.as_ref())
            .and_then(|cs| {
                cs.iter()
                    .find(|c| !burrata_core::models::is_placeholder_chapter_title(&c.title)
                        && c.start_seconds <= position && c.end_seconds > position)
            })
            .map(|c| json!({"title":c.title,"startSeconds":c.start_seconds,"endSeconds":c.end_seconds}))
            .unwrap_or(Value::Null)
    }
}

/// Revision and index validation share the exact mutation lock at the caller.
fn reorder_queue_state(
    s: &mut State,
    from: usize,
    to: usize,
    expected: Option<u64>,
) -> Result<(), String> {
    if expected.is_some_and(|revision| revision != s.queue_revision) {
        return Err("Queue revision changed before reorder".into());
    }
    if from >= s.queue.len() || to >= s.queue.len() {
        return Err("Queue position is out of range".into());
    }
    let selected = s.entries[s.index].clone();
    let track = s.queue.remove(from);
    let entry = s.entries.remove(from);
    s.queue.insert(to, track);
    s.entries.insert(to, entry);
    if from != to {
        if let Some(order) = &mut s.unshuffled_entries {
            let moved = &s.entries[to];
            let after = from < to;
            let neighbor = &s.entries[if after { to - 1 } else { to + 1 }];
            if let Some(old) = order.iter().position(|id| id == moved) {
                order.remove(old);
                let new = order
                    .iter()
                    .position(|id| id == neighbor)
                    .map(|index| index + usize::from(after))
                    .unwrap_or(order.len());
                order.insert(new, moved.clone());
            }
        }
    }
    mark_queue_changed(s);
    s.index = s.entries.iter().position(|id| *id == selected).unwrap_or(0);
    Ok(())
}

const OWNER_STATION: &str = "Only the owner can play this station.";

/// Remove validated, sorted positions including the idle selection, keeping
/// its successor selected when possible.
fn remove_idle_occurrences(state: &mut State, indices: &[usize]) -> Result<(), String> {
    refuse_exposing_station(state, indices)?;
    remove_rows(state, indices);
    Ok(())
}

/// The one check on where a removal leaves the selection, asked before anything changes: only
/// its owner's action may move it onto a temporary station.
fn refuse_exposing_station(state: &State, gone: &[usize]) -> Result<(), String> {
    if !burrata_store::storage::is_non_owner_call() || state.current_unsaved() {
        return Ok(());
    }
    let next = directory_radio::surviving_selection(state.queue.len(), state.index, &|i| {
        gone.contains(&i)
    });
    match next.and_then(|row| state.queue.get(row)) {
        Some(row) if state.unsaved(row) => Err(OWNER_STATION.into()),
        _ => Ok(()),
    }
}

fn remove_rows(state: &mut State, indices: &[usize]) {
    // An idle queue has no active audio to preserve.
    let kept = directory_radio::surviving_selection(state.queue.len(), state.index, &|i| {
        indices.binary_search(&i).is_ok()
    })
    .map(|kept| kept - indices.partition_point(|&index| index < kept));
    if indices.binary_search(&state.index).is_ok() {
        state.recovery = 0;
    }
    for index in indices.iter().copied().rev() {
        state.queue.remove(index);
        state.entries.remove(index);
    }
    state.index = kept.unwrap_or(0);
    mark_queue_changed(state);
}

/// Takes unmarked unsaved stations out of a queue that was read back.
fn drop_unmarked_stations(state: &mut State, store: &Store) {
    let rows: Vec<usize> = (0..state.queue.len())
        .filter(|&i| directory_radio::unmarked_station(store, &state.queue[i]))
        .collect();
    if rows.is_empty() {
        return;
    }
    let current = rows.binary_search(&state.index).is_ok();
    remove_rows(state, &rows);
    if current {
        state.position = 0.;
    }
}

/// Remove a selected set of occurrences in one revision, retaining the playing occurrence.
fn remove_queue_occurrences(
    s: &mut State,
    indices: &[usize],
    expected: Option<u64>,
) -> Result<(), String> {
    if expected.is_some_and(|revision| revision != s.queue_revision) {
        return Err("Queue revision changed before removal".into());
    }
    let mut indices = indices.to_vec();
    indices.sort_unstable();
    indices.dedup();
    if indices
        .iter()
        .any(|&index| index >= s.queue.len() || index == s.index)
    {
        return Err("Queue removal must reference existing non-playing occurrences".into());
    }
    if indices.is_empty() {
        return Ok(());
    }
    let selected = s.entries.get(s.index).cloned();
    for index in indices.into_iter().rev() {
        s.queue.remove(index);
        s.entries.remove(index);
    }
    s.index = selected
        .and_then(|id| s.entries.iter().position(|entry| *entry == id))
        .unwrap_or(0);
    mark_queue_changed(s);
    Ok(())
}

/// Validate an occurrence-addressed selection while the caller has exclusive
/// state access, then mutate only after every ownership check passes. Production
/// callers hold the state lock for this entire operation.
fn select_queue_occurrence<T>(
    state: &mut State,
    index: usize,
    expected_revision: Option<u64>,
    expected_entry_id: Option<&str>,
    mutation: impl FnOnce(&mut State) -> Result<T, String>,
) -> Result<T, String> {
    if expected_revision.is_some_and(|revision| revision != state.queue_revision) {
        return Err("Queue revision changed before selection".into());
    }
    if index >= state.queue.len() {
        return Err("Queue position is out of range".into());
    }
    if expected_entry_id
        .is_some_and(|entry_id| state.entries.get(index).map(String::as_str) != Some(entry_id))
    {
        return Err("Queue entry changed before selection".into());
    }
    mutation(state)
}

/// Unpin only the failed occurrence. Keep its identity, including any playlist
/// and loudness bindings, when a library manifest supplied the original track.
fn unpin_failed_youtube_occurrence(state: &mut State, index: usize) -> Result<(), String> {
    let track = &mut state.queue[index];
    if state.index != index
        || state.status != "failed"
        || track.provider != "youtube"
        || track.provenance["catalogProvider"] != "youtube-music"
        || track.provenance["userSelectedSource"] != true
        || !burrata_providers::playback_sources::valid_youtube_video_id(&track.provider_id)
        || track.id != format!("youtube:{}", track.provider_id)
        || track.source_url != format!("https://www.youtube.com/watch?v={}", track.provider_id)
    {
        return Err("The failed YouTube queue entry changed before retry".into());
    }
    if let Some(provenance) = track.provenance.as_object_mut() {
        provenance.remove("userSelectedSource");
    }
    let entry = &state.entries[index];
    // Keep the edited track in the queue when a later selection dehydrates
    // the manifest-backed rows.
    state.view_manifests.remove(entry);
    state.hydrated_view_entries.remove(entry);
    mark_queue_changed(state);
    Ok(())
}

fn mark_queue_changed(state: &mut State) {
    state.queue_revision = state.queue_revision.wrapping_add(1);
    let entries: HashSet<&str> = state.entries.iter().map(String::as_str).collect();
    if state
        .directory_tune
        .as_ref()
        .is_some_and(|(entry, _, _)| !entries.contains(entry.as_str()))
    {
        state.directory_tune = None;
    }
    if state
        .pause_after_entry_id
        .as_deref()
        .is_some_and(|id| !entries.contains(id))
    {
        state.pause_after_entry_id = None;
    }
    state
        .view_manifests
        .retain(|entry, _| entries.contains(entry.as_str()));
    let manifests: HashSet<&str> = state.view_manifests.values().map(String::as_str).collect();
    state
        .view_leases
        .retain(|manifest, _| manifests.contains(manifest.as_str()));
    state
        .hydrated_view_entries
        .retain(|entry| entries.contains(entry.as_str()));
    if let Some(order) = &mut state.unshuffled_entries {
        order.retain(|entry| entries.contains(entry.as_str()));
    }
    state
        .loudness_queue_contexts
        .retain(|entry_id, _| entries.contains(entry_id.as_str()));
    state
        .user_queued_entries
        .retain(|entry_id| entries.contains(entry_id.as_str()));
    state
        .queue_sources
        .retain(|entry_id, _| entries.contains(entry_id.as_str()));
    state.recent_track_failures.clear();
    state.failed_occurrence_ids.clear();
}

fn validate_loudness_album_queue_binding(
    resource: &crate::loudness::LoudnessResourceIdentity,
    tracks: &[Track],
) -> Result<(), String> {
    resource
        .validate()
        .map_err(|_| "Album loudness queue identity is invalid".to_owned())?;
    if resource.scope != crate::loudness::ResourceScope::Album
        || resource.members.len() != tracks.len()
        || tracks
            .iter()
            .zip(&resource.members)
            .any(|(track, member)| !loudness_album_resource_matches_track(resource, track, member))
    {
        return Err("Album loudness identity must match every queued occurrence in order".into());
    }
    Ok(())
}

struct ResolvedActivationProof {
    asset_id: String,
    expected_hash: String,
    input: String,
}

fn resolved_activation_proof(
    resolved: Option<&burrata_providers::playback_sources::ResolvedSource>,
) -> Result<Option<ResolvedActivationProof>, String> {
    let Some(resolved) = resolved.filter(|resolved| {
        matches!(
            resolved.quality["sourceKind"].as_str(),
            Some("localAsset" | "approximateAlbumExcerpt")
        )
    }) else {
        return Ok(None);
    };
    Ok(Some(ResolvedActivationProof {
        asset_id: resolved.quality["assetId"]
            .as_str()
            .ok_or("Local audio is not registered in the library")?
            .to_owned(),
        expected_hash: resolved.quality["hash"]
            .as_str()
            .ok_or("Local audio is not registered in the library")?
            .to_owned(),
        input: resolved.source.input.clone(),
    }))
}

fn validate_activation_track(
    store: &Store,
    track: &Track,
    resolved: Option<&ResolvedActivationProof>,
) -> Result<(), String> {
    if track.provider == "chapter" || track.provenance["chapter"].is_object() {
        burrata_providers::chapter_hydration::hydrate_chapter_range(&mut track.clone())?;
    }
    if track.id.trim().is_empty() || track.title.trim().is_empty() {
        return Err("Track identity or title is missing".into());
    }

    if let Some(path) = track.local_path.as_deref() {
        let asset = store
            .get_asset_by_path(path)?
            .ok_or("Local audio is not registered in the library")?;
        if track
            .asset_id
            .as_deref()
            .is_some_and(|asset_id| asset_id != asset.id)
        {
            return Err("Local audio is not registered in the library".into());
        }
        if !burrata_core::local_source::is_file(Path::new(path)) {
            return Err(
                "Local file is missing or has changed. Reconnect its folder or choose another file."
                    .into(),
            );
        }
    }

    if let Some(resolved) = resolved {
        let asset = store
            .get_asset_by_id(&resolved.asset_id)?
            .ok_or("Local audio is not registered in the library")?;
        if asset.path != resolved.input || asset.hash != resolved.expected_hash {
            return Err(
                "Local file is missing or has changed. Reconnect its folder or choose another file."
                    .into(),
            );
        }
        if !burrata_core::local_source::is_file(Path::new(&asset.path)) {
            return Err(
                "Local file is missing or has changed. Reconnect its folder or choose another file."
                    .into(),
            );
        }
    }
    Ok(())
}

fn validate_loudness_album_resource_member(
    resource: &crate::loudness::LoudnessResourceIdentity,
    asset_id: &str,
    file_hash: &str,
    range: crate::loudness::AudioRange,
) -> Result<(), String> {
    resource
        .validate()
        .map_err(|_| "Album loudness resource identity is invalid".to_owned())?;
    if resource.scope != crate::loudness::ResourceScope::Album
        || resource
            .inter_track_gaps_seconds
            .iter()
            .any(|gap| *gap != 0.0)
    {
        return Err("Album loudness resource does not match gapless playback".into());
    }
    let mut member_ids = HashSet::with_capacity(resource.members.len());
    if resource
        .members
        .iter()
        .any(|member| !member_ids.insert(member.asset_id.as_str()))
    {
        return Err("Album loudness resource contains duplicate assets".into());
    }
    if resource
        .members
        .iter()
        .filter(|member| {
            member.asset_id == asset_id && member.file_hash == file_hash && member.range == range
        })
        .count()
        != 1
    {
        return Err("Album loudness resource does not match this exact asset and range".into());
    }
    Ok(())
}

fn loudness_album_resource_matches_track(
    resource: &crate::loudness::LoudnessResourceIdentity,
    track: &Track,
    member: &crate::loudness::LoudnessAssetIdentity,
) -> bool {
    if resource.scope != crate::loudness::ResourceScope::Album
        || resource
            .inter_track_gaps_seconds
            .iter()
            .any(|gap| *gap != 0.0)
        || track.asset_id.as_deref() != Some(member.asset_id.as_str())
    {
        return false;
    }
    let expected =
        track
            .playback_range
            .as_ref()
            .map_or(crate::loudness::AudioRange::WHOLE_FILE, |range| {
                crate::loudness::AudioRange {
                    start_seconds: range.start_time,
                    end_seconds: Some(range.end_time),
                }
            });
    member.range == expected
}

fn bind_loudness_context_to_queue_range(
    state: &mut State,
    start: usize,
    count: usize,
    resource: Option<&crate::loudness::LoudnessResourceIdentity>,
) {
    if let Some(resource) = resource {
        for entry_id in state.entries.iter().skip(start).take(count) {
            state
                .loudness_queue_contexts
                .insert(entry_id.clone(), resource.clone());
        }
    }
}

fn bind_loudness_context_to_matching_queue(
    state: &mut State,
    resource: &crate::loudness::LoudnessResourceIdentity,
) -> Result<(), String> {
    resource
        .validate()
        .map_err(|_| "Album loudness queue identity is invalid".to_owned())?;
    if resource.scope != crate::loudness::ResourceScope::Album
        || resource.members.len() > state.queue.len()
    {
        return Err("Album loudness identity does not match the current queue".into());
    }
    let start = state
        .queue
        .windows(resource.members.len())
        .position(|tracks| {
            tracks.iter().zip(&resource.members).all(|(track, member)| {
                loudness_album_resource_matches_track(resource, track, member)
            })
        });
    let Some(start) = start else {
        return Err("Album loudness identity does not match an ordered queue occurrence".into());
    };
    bind_loudness_context_to_queue_range(state, start, resource.members.len(), Some(resource));
    Ok(())
}

// Terminal local failure: no source-cache invalidation, recovery, or queue advancement.
fn apply_local_storage_failure(
    state: &mut State,
    generation: u64,
    fault: crate::native_output::storage_fault::Fault,
) -> bool {
    if state.generation != generation
        || matches!(state.status.as_str(), "failed" | "idle" | "ended")
        || state.cancel.as_ref().is_some_and(|cancel| *cancel.borrow())
    {
        return false;
    }
    if let Some(cancel) = state.cancel.take() {
        let _ = cancel.send(true);
    }
    cancel_preload_state(state);
    state.generation_counter += 1;
    state.generation = state.generation_counter;
    state.output_ready = false;
    state.pending_seek_generation = None;
    state.steady_http_stream = false;
    state.seek_watchdog_epoch = state.seek_watchdog_epoch.wrapping_add(1);
    state.clear_current_marker();
    state.status = "failed".into();
    state.natural_queue_end = false;
    state.last_local_storage_failure = Some(json!(fault));
    state.message = match fault.kind {
        crate::native_output::storage_fault::Kind::QuotaExceeded | crate::native_output::storage_fault::Kind::NoSpace => "Playback stopped because local temporary storage is full. Free space, then retry.",
        _ => "Playback stopped because local temporary storage failed. Check available storage and permissions, then retry.",
    }.into();
    state.revision += 1;
    true
}

/// Record a finished passive stream measurement for display. Only the
/// `stream` info changes: the applied gain, status and mode stay exactly as the
/// track start chose them, so the audible level cannot move mid-song. Returns
/// true when the active generation changed and a snapshot should be published.
fn apply_stream_measurement(
    state: &mut State,
    generation: u64,
    info: crate::stream_loudness::StreamLoudnessInfo,
) -> bool {
    if state.generation == generation {
        state.loudness_status.stream = Some(info);
        state.revision = state.revision.wrapping_add(1);
        return true;
    }
    if let Some(preload) = state
        .preload
        .as_mut()
        .filter(|preload| preload.generation == generation)
    {
        preload.loudness_status.stream = Some(info);
    }
    false
}

fn apply_normalization_selection(
    state: &mut State,
    generation: u64,
    status: crate::loudness_manager::LoudnessStatus,
) -> bool {
    if state.generation == generation {
        state.loudness_status = status;
        state.revision = state.revision.wrapping_add(1);
        return true;
    }
    let preload_matches = state.preload.as_ref().is_some_and(|preload| {
        preload.generation == generation
            && preload_entry(state, preload.index) == Some(&preload.entry)
    });
    if preload_matches {
        state.preload.as_mut().unwrap().loudness_status = status;
        return true;
    }
    false
}

fn apply_buffering_event(
    state: &mut State,
    generation: u64,
    diagnostics: Option<BufferingDiagnostics>,
) -> bool {
    if state.generation != generation
        || matches!(state.status.as_str(), "paused" | "idle" | "failed")
    {
        return false;
    }
    if let Some(diagnostics) = diagnostics {
        state.last_buffering = Some(
            json!({"generation":generation,"seekSerial":state.seek_serial,"stream":diagnostics}),
        );
    }
    state.buffering_count += 1;
    state.status = "buffering".into();
    state.message = "Buffering audio…".into();
    state.revision += 1;
    true
}

fn steady_http_stream(input: &str, station: bool, known_duration: Option<f64>) -> bool {
    !station
        && (input.starts_with("http://") || input.starts_with("https://"))
        && known_duration.is_some_and(|seconds| seconds.is_finite() && seconds > 0.)
}

fn steady_buffering_watch_matches(
    state: &State,
    watched_generation: u64,
    watched_seek_serial: u64,
    watched_buffering_count: u64,
) -> bool {
    state.generation == watched_generation
        && state.seek_serial == watched_seek_serial
        && state.buffering_count == watched_buffering_count
        && state.status == "buffering"
        && state.first_audio_ms.is_some()
        && state.output_ready
        && state.pending_seek_generation.is_none()
        && (state.station.is_some() || state.steady_http_stream)
}

async fn wait_for_steady_buffering_deadline(
    mut updates: watch::Receiver<Value>,
    deadline: Instant,
    current: impl Fn() -> bool + Send + Sync + 'static,
) -> bool {
    let current: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(current);
    let waiter_current = current.clone();
    let owner_invalidated = async move {
        loop {
            if !waiter_current() || updates.changed().await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        biased;
        _ = owner_invalidated => false,
        _ = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            std::future::pending::<()>(),
        ) => current(),
    }
}

fn update_crossfade_progress(
    state: &mut State,
    from_generation: u64,
    to_generation: u64,
    progress: f64,
) -> Option<bool> {
    if state.generation != to_generation || !progress.is_finite() {
        return None;
    }
    let transition = state.crossfade_transition.as_mut()?;
    if transition.from_generation != from_generation || transition.to_generation != to_generation {
        return None;
    }
    transition.progress = progress.clamp(0.0, 1.0);
    let complete = transition.progress >= 1.0;
    if complete {
        state.crossfade_transition = None;
    }
    Some(complete)
}

fn clear_playback_failures(state: &mut State) {
    clear_current_source_failure(state);
    state.last_skipped_track_failure = None;
    state.last_recovery = None;
    clear_native_stall_history(state);
    state.healthy_output_since = None;
    state.replace_source_on_recovery = false;
    state.bypass_failed_local = false;
}

fn clear_current_source_failure(state: &mut State) {
    state.last_buffering = None;
    state.last_local_storage_failure = None;
    state.last_source_failure = None;
}

fn persisted_session_key(state: &State) -> PersistedSessionKey {
    PersistedSessionKey {
        queue_revision: state.queue_revision,
        index: state.index,
        position_bits: state.position.to_bits(),
        volume_bits: state.volume.to_bits(),
        repeat: state.repeat.clone(),
        shuffle: state.shuffle,
        finished: state.status == "ended",
    }
}

// The hook keeps the production snapshot/write ordering directly testable without an app.
fn persist_playback_state<E>(
    state: &Mutex<State>,
    persistence: &Mutex<()>,
    write: impl Fn(Option<&Value>, Option<&Value>) -> Result<(), E>,
    after_snapshot: impl FnOnce(),
) {
    // Acquire before snapshotting: locking only the writes still permits stale overwrites.
    let _persistence = persistence.lock().unwrap_or_else(|e| e.into_inner());
    let (queue_revision, queue, session_key, session) = {
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        let queue = (s.persisted_queue_revision != Some(s.queue_revision))
            .then(|| s.queue_checkpoint_value());
        let key = persisted_session_key(&s);
        let session = (s.persisted_session.as_ref() != Some(&key)).then(|| s.checkpoint_session());
        (s.queue_revision, queue, key, session)
    };
    after_snapshot();
    if queue.is_none() && session.is_none() {
        return;
    }
    if write(queue.as_ref(), session.as_ref()).is_err() {
        return;
    }
    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
    if queue.is_some() && s.queue_revision == queue_revision {
        s.persisted_queue_revision = Some(queue_revision);
    }
    if session.is_some() && persisted_session_key(&s) == session_key {
        s.persisted_session = Some(session_key);
    }
}

#[derive(Default)]
struct LocalBeats {
    generation: u64,
    version: (String, Option<i64>),
    asset: String,
    retry_after: Option<std::time::Instant>,
    running: bool,
    grid: Option<burrata_core::analysis_model::BeatGridMeasurement>,
    /// The model context the finished analysis was asked for. The grid itself
    /// can have less (or none, from the light fallback) without being redone.
    asked: usize,
}

/// The playing file's beats, and whether better ones are on their way.
#[derive(Default)]
struct LocalGrid {
    grid: Option<burrata_core::analysis_model::BeatGridMeasurement>,
    pending: bool,
}

impl LocalBeats {
    fn matches_audio(&self, asset: &str, version: &(String, Option<i64>)) -> bool {
        self.asset == asset && &self.version == version
    }

    /// The grid needs no analysis with `limit` frames of context.
    fn serves(&self, limit: usize) -> bool {
        self.grid
            .as_ref()
            .is_some_and(|g| self.asked >= limit || crate::beat_detection::sufficient(g, limit))
    }

    /// Store a finished analysis; a failed upgrade keeps the grid it had.
    fn finish(
        &mut self,
        grid: Option<burrata_core::analysis_model::BeatGridMeasurement>,
        limit: usize,
        now: std::time::Instant,
    ) {
        // Unsupported files must not be hashed again on every poll.
        if grid.is_none() {
            self.retry_after = Some(now + std::time::Duration::from_secs(60));
        } else {
            self.grid = grid;
            self.asked = limit;
        }
    }
}

struct Inner {
    local_beats: Mutex<LocalBeats>,
    host: Arc<dyn crate::host::EngineHost>,
    events: Arc<dyn burrata_core::event_sink::EventSink>,
    store: Arc<Store>,
    acquisition: Arc<AcquisitionManager>,
    history: Arc<PlaybackHistory>,
    state: Mutex<State>,
    directory_radio: Mutex<directory_radio::Results>,
    pending_native_sources: Mutex<HashMap<String, PendingNativeSource>>,
    persistence: Mutex<()>,
    persistence_requested: watch::Sender<u64>,
    commands: tokio::sync::Mutex<()>,
    migration_pending: AtomicBool,
    /// The saved queue has not been read: nothing is saved over it until it has.
    saved_queue_unread: AtomicBool,
    output: NativeOutput,
    observed_analysis: Arc<crate::observed_analysis::ObservedAnalysis>,
    stream_loudness: Arc<crate::stream_loudness::StreamLoudnessObserver>,
    loudness_verification: Arc<crate::loudness_manager::LocalVerificationMemo>,
    loudness_album_context: Mutex<Option<crate::loudness::LoudnessResourceIdentity>>,
    album_jobs: Arc<crate::album_loudness::AlbumLoudnessJobs>,
    album_wake: watch::Sender<playback_album::Trigger>,
    /// Album members of the playing queue, remembered so a plan made while the
    /// state lock is held still sees the album (see `album_members_for`).
    loudness_album_members: Mutex<Option<(Vec<crate::album_loudness::AlbumMemberRef>, usize)>>,
    updates: watch::Sender<Value>,
    audible: watch::Sender<bool>,
    playing_track_identifications: PlayingTrackIdentifications,
    radio_events: mpsc::UnboundedSender<RadioEvent>,
}
#[derive(Clone)]
pub struct PlaybackService {
    inner: Arc<Inner>,
}

/// Full native playback state captured for a backup checkpoint. Routine
/// playback snapshots are paginated; backup callers must use this seam instead.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackBackupCheckpoint {
    pub engine: String,
    pub revision: u64,
    pub queue_revision: u64,
    /// Present only when native playback is the active engine.
    pub queue: Option<Value>,
    /// Present only when native playback is the active engine.
    pub session: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveBpmPlaybackEstimate {
    pub model_grid: bool,
    /// Advances only on an audio-confirmed radio tempo transition.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_beat_epoch: Option<u64>,
    /// False when only the legacy tempo fallback returned a value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trailing_grid: Option<bool>,
    /// Song position of the last consumed sample before device compensation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_end_seconds: Option<f64>,
    pub generation: u64,
    pub seek_serial: u64,
    pub track_id: String,
    #[serde(flatten)]
    pub estimate: crate::live_bpm::LiveBpmEstimate,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveKeyPlaybackEstimate {
    pub generation: u64,
    pub seek_serial: u64,
    pub track_id: String,
    #[serde(flatten)]
    pub estimate: crate::live_key::LiveKeyEstimate,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LivePlaybackEstimates {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat_grid: Option<burrata_core::analysis_model::BeatGridMeasurement>,
    /// The mode `beat_grid` is final for; absent while a better one is on its way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat_grid_for: Option<burrata_core::models::BeatDetectionMode>,
    pub beat_silent: bool,
    pub bpm: Option<LiveBpmPlaybackEstimate>,
    pub key: Option<LiveKeyPlaybackEstimate>,
}
type QueuedPlaybackCommit = Box<dyn FnOnce(Value) -> Result<(), String> + Send>;

/// The guard is required at this boundary so snapshot capture and receipt commit
/// cannot be moved outside command serialization accidentally.
fn commit_queued_playback(
    _command: &tokio::sync::MutexGuard<'_, ()>,
    snapshot: impl FnOnce() -> Value,
    commit: Option<QueuedPlaybackCommit>,
) -> Result<(), String> {
    if let Some(commit) = commit {
        commit(snapshot())?;
    }
    Ok(())
}

fn opus_r128_album_identity_matches(
    tags: &crate::loudness_analysis::LocalTagMeasurements,
    track: &Track,
) -> bool {
    let Some(tag_album) = tags
        .album
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    let Some(expected_album) = track
        .album
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    let Some(tag_artist) = tags
        .album_artist
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    let Some(expected_artist) = track
        .album_artist
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    tag_album.eq_ignore_ascii_case(expected_album)
        && tag_artist.eq_ignore_ascii_case(expected_artist)
}

fn opus_r128_album_context_matches(
    tags: &crate::loudness_analysis::LocalTagMeasurements,
    track: &Track,
    context: Option<&crate::loudness::LoudnessResourceIdentity>,
    asset_id: &str,
    file_hash: &str,
    range: crate::loudness::AudioRange,
) -> bool {
    context.is_some_and(|context| {
        context.scope == crate::loudness::ResourceScope::Album
            && context.members.iter().any(|member| {
                member.asset_id == asset_id
                    && member.file_hash == file_hash
                    && member.range == range
            })
    }) && opus_r128_album_identity_matches(tags, track)
}

fn local_track_normalization_decision(
    tags: Option<&crate::loudness_analysis::LocalTagMeasurements>,
    is_opus: bool,
    range: crate::loudness::AudioRange,
    exact_true_peak: Option<f64>,
    header_gain_applied_once: bool,
    record: Option<&crate::loudness::LoudnessRecord>,
    policy: crate::loudness::GainPolicy,
    mode: crate::loudness::NormalizationMode,
    web_audio_stereo_route: bool,
) -> Option<(f64, crate::loudness::MeasurementProvenance)> {
    let mixed_opus_tags =
        is_opus && tags.is_some_and(crate::loudness_analysis::opus_comment_schemes_are_mixed);
    if !mixed_opus_tags {
        if is_opus && tags.is_some_and(|tags| tags.opus_r128_track_tag_present) {
            if let Some(tags) = tags {
                if let crate::loudness::GainDecision::ApplyDb(gain) =
                    crate::loudness_analysis::decide_verified_opus_r128_tag(
                        tags,
                        false,
                        true,
                        range,
                        exact_true_peak,
                        header_gain_applied_once,
                        policy,
                        mode,
                    )
                {
                    return Some((gain, crate::loudness::MeasurementProvenance::OpusR128Track));
                }
            }
        }
        if let Some(tag) = tags.and_then(|tags| tags.track_replaygain) {
            if let crate::loudness::GainDecision::ApplyDb(gain) =
                tag.decide_gain_with_output_peak_bound(policy, mode, exact_true_peak)
            {
                return Some((
                    gain,
                    crate::loudness::MeasurementProvenance::ReplayGainTrack,
                ));
            }
        }
    }
    // Malformed/duplicate/mixed comments never authorize tag gain. A current
    // resource-bound LUFS/peak analysis is independent evidence and remains usable.
    record.and_then(|record| {
        let integrated = record.playback_integrated_lufs_for_route(web_audio_stereo_route)?;
        match (crate::loudness::LoudnessMeasurement {
            integrated_lufs: integrated,
            true_peak_dbtp: None,
        })
        .decide_gain_with_output_peak_bound(
            record.playback_true_peak_bound_dbtp(web_audio_stereo_route),
            policy,
            mode,
        ) {
            crate::loudness::GainDecision::ApplyDb(gain) => Some((gain, record.provenance)),
            _ => None,
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveOpusDecoderCapability {
    executable_path: std::path::PathBuf,
    executable_sha256: String,
}

fn active_opus_decoder_capability(
    source: &crate::native_output::AudioSource,
) -> Option<ActiveOpusDecoderCapability> {
    let hint = source.decoder_hint.as_ref()?;
    let fingerprint = hint.decoder_fingerprint.as_deref()?;
    if hint.decode_policy != crate::native_output::AudioSourceDecodePolicy::FfmpegOggOpusHeadGain
        || hint.mime_type.as_deref() != Some("audio/ogg")
        || !hint
            .codec
            .as_deref()
            .is_some_and(|codec| codec.eq_ignore_ascii_case("opus"))
        || !source.ffmpeg.is_absolute()
        || fingerprint.len() != 64
        || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    Some(ActiveOpusDecoderCapability {
        executable_path: source.ffmpeg.clone(),
        executable_sha256: fingerprint.to_ascii_lowercase(),
    })
}

fn attach_active_opus_decoder_capability(
    source: &mut crate::native_output::AudioSource,
    capability: Option<&ActiveOpusDecoderCapability>,
) {
    let Some(capability) = capability else {
        return;
    };
    source.ffmpeg = capability.executable_path.clone();
    source.decoder_hint = Some(crate::native_output::AudioSourceDecoderHint {
        mime_type: Some("audio/ogg".into()),
        codec: Some("opus".into()),
        duration_seconds: None,
        content_length: None,
        has_video: false,
        decode_policy: crate::native_output::AudioSourceDecodePolicy::FfmpegOggOpusHeadGain,
        decoder_fingerprint: Some(capability.executable_sha256.clone()),
    });
}

fn registered_source_with_opus_capability(
    input: &str,
    capability: Option<&ActiveOpusDecoderCapability>,
) -> crate::native_output::AudioSource {
    let mut source = crate::native_output::AudioSource {
        input: input.to_owned(),
        ffmpeg: "ffmpeg".into(),
        headers: vec![],
        decoder_hint: None,
        cenc: None,
        transport: Default::default(),
    };
    attach_active_opus_decoder_capability(&mut source, capability);
    source
}

fn gapless_completion_diagnostic(
    state: &State,
    from_generation: u64,
    to_generation: u64,
    position: f64,
) -> Option<(
    Value,
    burrata_providers::playback_diagnostics::NativeDiagnosticMoment,
)> {
    if state.generation != from_generation
        || !matches!(state.status.as_str(), "playing" | "paused")
        || !position.is_finite()
        || position < 0.0
        || state.crossfade_transition.is_some()
        || !state.preload.as_ref().is_some_and(|next| {
            next.generation == to_generation
                && preload_entry(state, next.index) == Some(&next.entry)
        })
    {
        return None;
    }
    let whole_recording = state.offset == 0.0 && state.end.is_none() && state.station.is_none();
    let mut snapshot = state.snapshot(true, false);
    snapshot["position"] = json!(position);
    if whole_recording {
        snapshot["duration"] = json!(position);
    }
    Some((
        snapshot,
        if whole_recording {
            burrata_providers::playback_diagnostics::NativeDiagnosticMoment::CleanEof
        } else {
            burrata_providers::playback_diagnostics::NativeDiagnosticMoment::OutputEnded
        },
    ))
}

fn adopt_preloaded_opus_capability(state: &mut State, preload: &Preloaded) {
    state.opus_decoder_capability = preload.opus_decoder_capability.clone();
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CurrentPlayableCodec {
    codec: String,
    container: String,
}

fn current_file_is_ogg_opus(
    asset: &burrata_core::models::LocalAsset,
    probed: &CurrentPlayableCodec,
) -> bool {
    asset.final_codec.eq_ignore_ascii_case("opus")
        && probed.codec.eq_ignore_ascii_case("opus")
        && probed
            .container
            .split(',')
            .any(|container| container.eq_ignore_ascii_case("ogg"))
}

fn native_opus_decode_preprobe_eligible(
    source: &crate::native_output::AudioSource,
    asset: &burrata_core::models::LocalAsset,
    mode: crate::loudness::NormalizationMode,
    range: crate::loudness::AudioRange,
) -> bool {
    mode != crate::loudness::NormalizationMode::Off
        && range == crate::loudness::AudioRange::WHOLE_FILE
        && source.cenc.is_none()
        && !source.input.starts_with("http://")
        && !source.input.starts_with("https://")
        && !source.input.starts_with("ytdl://")
        && source.input == asset.path
        && asset.final_codec.eq_ignore_ascii_case("opus")
}

fn native_opus_decode_policy_eligible(
    source: &crate::native_output::AudioSource,
    asset: &burrata_core::models::LocalAsset,
    probed: &CurrentPlayableCodec,
    mode: crate::loudness::NormalizationMode,
    range: crate::loudness::AudioRange,
) -> bool {
    native_opus_decode_preprobe_eligible(source, asset, mode, range)
        && current_file_is_ogg_opus(asset, probed)
}

fn apply_native_opus_decode_policy(
    source: &mut crate::native_output::AudioSource,
    asset: &burrata_core::models::LocalAsset,
    decoder_fingerprint: String,
) {
    let codec = asset.final_codec.clone();
    source.decoder_hint = Some(crate::native_output::AudioSourceDecoderHint {
        mime_type: Some("audio/ogg".into()),
        codec: Some(codec),
        duration_seconds: None,
        content_length: None,
        has_video: false,
        decode_policy: crate::native_output::AudioSourceDecodePolicy::FfmpegOggOpusHeadGain,
        decoder_fingerprint: Some(decoder_fingerprint),
    });
}

async fn probe_current_playable_codec(
    store: &burrata_store::storage::Store,
    asset: &burrata_core::models::LocalAsset,
) -> Option<CurrentPlayableCodec> {
    let current = store.get_asset_by_id(&asset.id).ok().flatten()?;
    if current.path != asset.path || current.hash != asset.hash {
        return None;
    }
    let settings = store.settings().ok()?;
    let mut command = tokio::process::Command::new(burrata_providers::tools::executable(
        &settings.ffprobe_path,
        "ffprobe",
    ));
    command
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name:format=format_name",
            "-of",
            "json",
        ])
        .arg(&asset.path);
    burrata_providers::tools::configure_no_console_tokio(&mut command);
    let output = crate::opus_decoder_capability::bounded_command_output(
        &mut command,
        4096,
        4096,
        std::time::Duration::from_secs(2),
    )
    .await?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let codec = value["streams"]
        .as_array()?
        .first()?
        .get("codec_name")?
        .as_str()?
        .to_owned();
    let container = value["format"].get("format_name")?.as_str()?.to_owned();
    Some(CurrentPlayableCodec { codec, container })
}

async fn set_registered_native_opus_decode_policy(
    store: &burrata_store::storage::Store,
    source: &mut crate::native_output::AudioSource,
    mode: crate::loudness::NormalizationMode,
    range: crate::loudness::AudioRange,
) -> bool {
    if mode == crate::loudness::NormalizationMode::Off
        || range != crate::loudness::AudioRange::WHOLE_FILE
        || source.cenc.is_some()
        || source.input.starts_with("http://")
        || source.input.starts_with("https://")
        || source.input.starts_with("ytdl://")
    {
        return false;
    }
    let Ok(Some(asset)) = store.get_asset_by_path(&source.input) else {
        return false;
    };
    if !native_opus_decode_preprobe_eligible(source, &asset, mode, range) {
        return false;
    }
    let Some(probed) = probe_current_playable_codec(store, &asset).await else {
        return false;
    };
    if !native_opus_decode_policy_eligible(source, &asset, &probed, mode, range) {
        return false;
    }
    // Capability is cached only after a selected local source has triggered a
    // bounded self-test of this exact configured FFmpeg executable. The first
    // play remains unnormalized; only a later play can consume a passed result.
    let Some(confirmed_ffmpeg) =
        crate::opus_decoder_capability::confirmed_executable(&source.ffmpeg).await
    else {
        return false;
    };
    // Bind playback to the exact canonical executable whose identity passed,
    // rather than resolving a mutable PATH name again in the decoder worker.
    source.ffmpeg = confirmed_ffmpeg.executable_path;
    apply_native_opus_decode_policy(source, &asset, confirmed_ffmpeg.executable_sha256);
    true
}

async fn migrate_only_if_pending(
    pending: &AtomicBool,
    snapshot: impl FnOnce() -> Value,
    migrate: impl std::future::Future<Output = Result<Value, String>>,
) -> Result<Value, String> {
    if pending.load(Ordering::Acquire) {
        migrate.await
    } else {
        Ok(snapshot())
    }
}

/// Until the party confirms this output, a cancelled request or failed
/// resolver must leave no delayed start behind.
pub struct PendingPartyOutput<'a> {
    engine: &'a PlaybackService,
    original: Option<QueueUndo>,
    entry: String,
    paused: bool,
}

impl PendingPartyOutput<'_> {
    pub async fn ready(&self) -> bool {
        let mut updates = self.engine.subscribe();
        let wait = async {
            loop {
                {
                    let state = self.engine.inner.state.lock().unwrap();
                    if state.entries.get(state.index) != Some(&self.entry) {
                        return false;
                    }
                    match state.status.as_str() {
                        "paused" => return self.paused,
                        "playing" => return !self.paused,
                        "buffering" | "resolving" => (),
                        _ => return false,
                    }
                }
                if updates.changed().await.is_err() {
                    return false;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(8), wait)
            .await
            .unwrap_or(false)
    }
    pub fn commit(mut self) {
        self.original = None;
    }
}

impl Drop for PendingPartyOutput<'_> {
    fn drop(&mut self) {
        let Some(original) = self.original.take() else {
            return;
        };
        let mut state = self.engine.inner.state.lock().unwrap();
        if !state.entries.contains(&self.entry) {
            return;
        }
        self.engine.cancel_locked(&mut state);
        apply_queue_record(&mut state, original);
        restore_needs_no_resolution(&mut state, true);
        if state.queue.is_empty() {
            state.status = "idle".into();
        }
        drop(state);
        self.engine.publish();
    }
}

impl PlaybackService {
    /// Only the server owner can reserve native output. Never displace an
    /// unrelated playback session or reconstruct tracks from browser data.
    pub fn prepare_party_output(
        &self,
        rows: Vec<(String, Track)>,
        position: f64,
        paused: bool,
    ) -> Result<PendingPartyOutput<'_>, String> {
        let _commands = self
            .inner
            .commands
            .try_lock()
            .map_err(|_| "Playback is busy")?;
        if !self.native_enabled()
            || self.inner.migration_pending.load(Ordering::Acquire)
            || rows.is_empty()
            || !position.is_finite()
            || position < 0.
            || restored_track_is_at_end(&rows[0].1, position)
        {
            return Err("Server playback is unavailable".into());
        }
        let (entries, tracks): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        let entry = entries[0].clone();
        let original = {
            let mut state = self.inner.state.lock().unwrap();
            if !state.queue.is_empty()
                && (state.status != "paused" || state.entries.get(state.index) != Some(&entry))
            {
                return Err("The server already has another queue".into());
            }
            let original = capture_queue_record(&state, 0);
            let saved = json!({"entryIds":entries,"tracks":tracks,"position":position,"currentEntryId":entry,"queueRevision":state.queue_revision+1,"volume":state.volume,"repeat":state.repeat,"shuffle":state.shuffle});
            restore_state(&mut state, &saved)?;
            drop_unmarked_stations(&mut state, &self.inner.store);
            self.cancel_locked(&mut state);
            restore_needs_no_resolution(&mut state, true);
            original
        };
        if paused {
            self.publish();
        } else {
            self.start_with_pause(None, position, false, false);
        }
        Ok(PendingPartyOutput {
            engine: self,
            original: Some(original),
            entry,
            paused,
        })
    }
}

impl PlaybackService {
    pub fn new(
        host: Arc<dyn crate::host::EngineHost>,
        event_sink: Arc<dyn burrata_core::event_sink::EventSink>,
        store: Arc<Store>,
        acquisition: Arc<AcquisitionManager>,
        history: Arc<PlaybackHistory>,
    ) -> Result<Arc<Self>, String> {
        let migration_pending = crate::native_session_migration::needs_legacy_session(&store)?;
        let _ = store.playback_settings()?;
        let (events_tx, mut events) = mpsc::unbounded_channel();
        #[cfg(test)]
        crate::install_test_runtime();
        let output = NativeOutput::new(events_tx)?;
        let (updates, _) = watch::channel(json!({"engine":"native","status":"idle"}));
        let (audible, _) = watch::channel(false);
        let (radio_events, mut radio_rx) = mpsc::unbounded_channel();
        let (state, saved_queue_unread) = if migration_pending {
            (State::for_store(&store), false)
        } else {
            match saved_queue::load(&store) {
                Ok(state) => (state, false),
                Err(saved_queue::Unread) => (saved_queue::unread_state(&store), true),
            }
        };
        let observed_analysis = crate::observed_analysis::ObservedAnalysis::new(store.clone());
        let (persistence_requested, mut persistence_requests) = watch::channel(0u64);
        let analysis_events = event_sink.clone();
        observed_analysis.set_event_sink(Arc::new(move |payload| {
            analysis_events.emit_json("stream-analysis-updated", payload);
        }));
        let stream_loudness = crate::stream_loudness::StreamLoudnessObserver::new(store.clone());
        let (album_wake, album_requests) = watch::channel(playback_album::Trigger::default());
        let service = Arc::new(Self {
            inner: Arc::new(Inner {
                local_beats: Default::default(),
                host,
                events: event_sink,
                observed_analysis,
                stream_loudness,
                store,
                acquisition,
                history,
                state: Mutex::new(state),
                directory_radio: Default::default(),
                pending_native_sources: Mutex::new(HashMap::new()),
                persistence: Mutex::new(()),
                persistence_requested,
                commands: tokio::sync::Mutex::new(()),
                migration_pending: AtomicBool::new(migration_pending),
                saved_queue_unread: AtomicBool::new(saved_queue_unread),
                output,
                loudness_verification: Arc::new(
                    crate::loudness_manager::LocalVerificationMemo::default(),
                ),
                loudness_album_context: Mutex::new(None),
                album_jobs: crate::album_loudness::AlbumLoudnessJobs::new(),
                album_wake,
                loudness_album_members: Mutex::new(None),
                updates,
                audible,
                playing_track_identifications: PlayingTrackIdentifications::default(),
                radio_events,
            }),
        });
        playback_album::listen(Arc::downgrade(&service), album_requests);
        let weak = Arc::downgrade(&service);
        service
            .inner
            .stream_loudness
            .set_listener(Arc::new(move |generation, info| {
                if let Some(service) = weak.upgrade() {
                    service.stream_loudness_measured(generation, info);
                }
            }));
        if saved_queue_unread {
            service.retry_saved_queue();
        }
        let weak = Arc::downgrade(&service);
        burrata_core::rt::spawn(async move {
            while persistence_requests.changed().await.is_ok() {
                persistence_requests.borrow_and_update();
                let Some(service) = weak.upgrade() else { break };
                // A single writer preserves checkpoint order and coalesces position
                // updates while SQLite is busy. Never hold the command lock here.
                let _ = tokio::task::spawn_blocking(move || service.persist_blocking()).await;
            }
        });
        let weak = Arc::downgrade(&service);
        burrata_core::rt::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(service) = weak.upgrade() else { break };
                service.output_event(event).await;
            }
        });
        let weak = Arc::downgrade(&service);
        burrata_core::rt::spawn(async move {
            while let Some(event) = radio_rx.recv().await {
                let Some(service) = weak.upgrade() else { break };
                service.radio_event(event);
            }
        });
        service.publish();
        Ok(service)
    }
    pub fn native_enabled(&self) -> bool {
        true
    }

    pub fn loudness_settings(&self) -> Result<crate::loudness_manager::LoudnessSettings, String> {
        crate::loudness_manager::load_settings(&self.inner.store)
    }

    pub fn set_loudness_album_context(
        &self,
        resource: Option<crate::loudness::LoudnessResourceIdentity>,
    ) -> Result<(), String> {
        if let Some(resource) = resource.as_ref() {
            resource
                .validate()
                .map_err(|_| "Album loudness resource identity is invalid".to_owned())?;
            if resource.scope != crate::loudness::ResourceScope::Album {
                return Err("Album context must identify an ordered album programme".into());
            }
            if resource
                .inter_track_gaps_seconds
                .iter()
                .any(|gap| *gap != 0.0)
            {
                return Err("Album loudness context must match gapless queue playback".into());
            }
        }
        *self
            .inner
            .loudness_album_context
            .lock()
            .map_err(|_| "Album loudness context is unavailable")? = resource;
        Ok(())
    }

    /// Return the shared normalization decision for one exact registered local
    /// asset. WebView callers use the same trusted tags, cache and verification
    /// policy as native output; caller supplied paths and metadata are ignored.
    pub fn loudness_decision_for_registered_asset(
        &self,
        asset_id: &str,
        range: crate::loudness::AudioRange,
        album_resource: Option<crate::loudness::LoudnessResourceIdentity>,
    ) -> Result<crate::loudness_manager::LoudnessStatus, String> {
        let settings = crate::loudness_manager::load_settings(&self.inner.store)?;
        if settings.mode == crate::loudness::NormalizationMode::Off {
            return Ok(crate::loudness_manager::LoudnessStatus::off());
        }
        range
            .validate()
            .map_err(|_| "Loudness playback range is invalid".to_owned())?;
        let asset = self
            .inner
            .store
            .get_asset_by_id(asset_id)
            .map_err(|error| error.to_string())?
            .ok_or("Selected local audio asset is no longer registered")?;
        let effective_range = if is_cropped_chapter_asset(&asset.track, &asset) {
            crate::loudness::AudioRange::WHOLE_FILE
        } else {
            range
        };
        if let Some(resource) = album_resource.as_ref() {
            validate_loudness_album_resource_member(
                resource,
                &asset.id,
                &asset.hash,
                effective_range,
            )?;
            for member in &resource.members {
                let registered = self
                    .inner
                    .store
                    .get_asset_by_id(&member.asset_id)
                    .map_err(|error| error.to_string())?
                    .ok_or("Album loudness member is no longer registered")?;
                if registered.hash != member.file_hash {
                    return Err("Album loudness member changed since programme selection".into());
                }
            }
        }
        let source = crate::native_output::AudioSource {
            input: asset.path.clone(),
            ffmpeg: self
                .inner
                .store
                .playback_settings()
                .map(|settings| {
                    burrata_providers::tools::executable(&settings.ffmpeg_path, "ffmpeg")
                })
                .unwrap_or_else(|_| "ffmpeg".into()),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        };
        let (_, status) = self.resolved_source_loudness_with_album_context(
            &settings,
            &source,
            &asset.track,
            None,
            None,
            range,
            album_resource,
            false,
            true,
            true,
        );
        Ok(status)
    }

    pub fn loudness_settings_changed(&self) {
        self.inner.album_wake.send_modify(|_| {});
    }

    pub fn set_loudness_settings(
        &self,
        settings: crate::loudness_manager::LoudnessSettings,
    ) -> Result<crate::loudness_manager::LoudnessStatus, String> {
        let previous =
            crate::loudness_manager::load_settings(&self.inner.store).unwrap_or_default();
        let settings_changed = previous != settings;
        crate::loudness_manager::save_settings(&self.inner.store, &settings)?;
        if settings_changed {
            self.loudness_settings_changed();
            // Changing analysis policy must not reselect gain mid-song.
            let mut policy_only = previous;
            policy_only.measure_online_songs = settings.measure_online_songs;
            policy_only.analyze_when_idle = settings.analyze_when_idle;
            if policy_only == settings {
                return Ok(self.inner.state.lock().unwrap().loudness_status.clone());
            }
        }
        self.refresh_normalization_with_settings(settings, settings_changed)
    }

    pub fn refresh_normalization(&self) -> Result<crate::loudness_manager::LoudnessStatus, String> {
        let settings = crate::loudness_manager::load_settings(&self.inner.store)?;
        self.refresh_normalization_with_settings(settings, false)
    }

    fn refresh_normalization_with_settings(
        &self,
        settings: crate::loudness_manager::LoudnessSettings,
        settings_changed: bool,
    ) -> Result<crate::loudness_manager::LoudnessStatus, String> {
        let (
            generation,
            track,
            candidate,
            quality,
            station,
            cancel,
            active_opus_decoder_capability,
            queued_preload,
            unresolved_preload,
        ) = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // Fence resolver-only work while holding the same state lock it
            // must acquire to publish its resolved source and queued PCM.
            let unresolved_preload =
                fence_unresolved_preload_for_settings_change(&mut state, settings_changed);
            let queued_preload = state.preload.as_ref().and_then(|preload| {
                Some((
                    preload.generation,
                    preload.index,
                    preload.entry.clone(),
                    state
                        .manual_fade
                        .as_ref()
                        .filter(|request| request.entry == preload.entry)
                        .and_then(|request| request.replacement.as_ref())
                        .map_or_else(
                            || state.queue.get(preload.index),
                            |selection| selection.tracks.get(preload.index),
                        )?
                        .clone(),
                    preload.candidate.clone(),
                    preload.quality.clone(),
                    crate::loudness::AudioRange {
                        start_seconds: preload.offset,
                        end_seconds: preload.end,
                    },
                    preload.loudness_album_context.clone(),
                    preload.opus_decoder_capability.clone(),
                    state
                        .preload_cancel
                        .as_ref()
                        .map(|sender| sender.subscribe()),
                ))
            });
            (
                state.generation,
                state.track().cloned(),
                state.candidate.clone(),
                state.quality.clone(),
                state.station.clone(),
                state.cancel.as_ref().map(|sender| sender.subscribe()),
                state.opus_decoder_capability.clone(),
                queued_preload,
                unresolved_preload,
            )
        };
        let plan = if settings.mode == crate::loudness::NormalizationMode::Off {
            crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                crate::loudness_manager::LoudnessStatus::off(),
            )
        } else if !self.native_enabled() {
            crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                crate::loudness_manager::LoudnessStatus::unavailable(
                    settings.mode,
                    "The active WebView audio route has not reported normalization capability",
                    None,
                ),
            )
        } else if let Some(plan) = track.as_ref().and_then(|track| {
            self.stream_loudness_plan(
                &settings,
                track,
                candidate.as_ref(),
                &quality,
                station.is_some(),
                crate::loudness::AudioRange::WHOLE_FILE,
            )
        }) {
            plan
        } else if station.is_some() || candidate.is_some() {
            crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                crate::loudness_manager::LoudnessStatus::unavailable(
                    settings.mode,
                    "This remote or live audio source has no trusted resource-bound measurement",
                    None,
                ),
            )
        } else if let Some(track) = track.as_ref() {
            self.native_loudness_plan_for_registered_track(
                &settings,
                track,
                cancel,
                active_opus_decoder_capability,
            )
        } else {
            crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                crate::loudness_manager::LoudnessStatus::unavailable(
                    settings.mode,
                    "No active audio resource is selected",
                    None,
                ),
            )
        };
        let queued_plan = queued_preload.as_ref().map(
            |(
                queued_generation,
                _index,
                _entry,
                queued_track,
                queued_candidate,queued_quality,
                queued_range,
                queued_album_context,
                queued_opus_decoder_capability,
                queued_cancel,
            )| {
                let plan = if settings.mode == crate::loudness::NormalizationMode::Off {
                    crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                        crate::loudness_manager::LoudnessStatus::off(),
                    )
                } else if !self.native_enabled() {
                    crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                        crate::loudness_manager::LoudnessStatus::unavailable(
                            settings.mode,
                            "The active WebView audio route has not reported normalization capability",
                            None,
                        ),
                    )
                } else if let Some(plan) = self.stream_loudness_plan(
                    &settings,
                    queued_track,
                    queued_candidate.as_ref(),&queued_quality,
                    false,
                    *queued_range,
                ) {
                    plan
                } else if queued_candidate.is_some() || queued_track.local_path.is_none() {
                    crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                        crate::loudness_manager::LoudnessStatus::unavailable(
                            settings.mode,
                            "This remote or live audio source has no trusted resource-bound measurement",
                            None,
                        ),
                    )
                } else {
                    let queued_source = registered_source_with_opus_capability(
                        queued_track.local_path.as_deref().unwrap_or_default(),
                        queued_opus_decoder_capability.as_ref(),
                    );
                    self.resolved_native_loudness_plan(
                        &settings,
                        &queued_source,
                        queued_track,
                        None,
                        queued_cancel.clone(),
                        *queued_range,
                        queued_album_context.clone(),
                        false,
                    )
                };
                (*queued_generation, plan)
            },
        );
        let status = plan.pending_status();
        {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.generation == generation {
                state.loudness_status = status.clone();
                state.revision += 1;
            }
            if let (
                Some((queued_generation, queued_plan)),
                Some((_, queued_index, queued_entry, ..)),
            ) = (queued_plan.as_ref(), queued_preload.as_ref())
            {
                let occurrence_matches = preload_entry(&state, *queued_index) == Some(queued_entry);
                if occurrence_matches {
                    if let Some(preload) = state.preload.as_mut().filter(|preload| {
                        preload.generation == *queued_generation
                            && preload.index == *queued_index
                            && preload.entry == *queued_entry
                    }) {
                        preload.loudness_status = queued_plan.pending_status();
                    }
                }
            }
        }
        self.publish();
        let active_update = if self.native_enabled() && generation > 0 {
            self.inner
                .output
                .send(OutputCommand::NormalizationGainPlan {
                    queued_only: false,
                    generation,
                    plan,
                    ramp_ms: 80,
                })
        } else {
            Ok(())
        };
        let queued_update = if self.native_enabled() {
            if let Some((queued_generation, queued_plan)) = queued_plan {
                self.inner
                    .output
                    .send(OutputCommand::NormalizationGainPlan {
                        queued_only: false,
                        generation: queued_generation,
                        plan: queued_plan,
                        ramp_ms: 80,
                    })
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        if unresolved_preload {
            // No queued PCM existed at the locked fence; the canceled owner
            // cannot enqueue after it. A fresh prepare may already own the slot.
            self.prepare_next();
        }
        active_update?;
        queued_update?;
        if settings_changed {
            let current_generation = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .generation;
            if current_generation != generation {
                let current_settings =
                    crate::loudness_manager::load_settings(&self.inner.store).unwrap_or(settings);
                return self.refresh_normalization_with_settings(current_settings, false);
            }
        }
        Ok(status)
    }

    /// A passive measurement finished. It updates what Track info shows and
    /// nothing else: the gain chosen at track start is never touched, so the
    /// level cannot change mid-song. The next play picks the value up.
    fn stream_loudness_measured(
        &self,
        generation: u64,
        info: crate::stream_loudness::StreamLoudnessInfo,
    ) {
        let changed = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            apply_stream_measurement(&mut state, generation, info)
        };
        self.refresh_queued_album();
        if changed {
            self.publish();
        }
    }

    /// Stream plan: a stored measurement, else the provider's hint, decided at
    /// track start with the user's existing normalization mode. `None` when the
    /// source is not a stream this feature covers.
    fn stream_loudness_plan(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        track: &Track,
        candidate: Option<&Candidate>,
        quality: &Value,
        has_station: bool,
        range: crate::loudness::AudioRange,
    ) -> Option<crate::loudness_manager::NativeNormalizationGainPlan> {
        if has_station || range != crate::loudness::AudioRange::WHOLE_FILE {
            return None;
        }
        let lookup =
            crate::stream_loudness::resolved_lookup(&self.inner.store, track, candidate, quality)?;
        let mut status = lookup.status(settings);
        if settings.mode != crate::loudness::NormalizationMode::Off {
            if let Some((members, expected)) = self.album_members_for(track) {
                let summary =
                    crate::album_loudness::summarize(&self.inner.store, &members, expected);
                // Every track measured: the album gain replaces the per-track one.
                if let Some(mut album) = crate::album_loudness::album_status(
                    settings,
                    &summary,
                    status.source_resource_key.clone(),
                ) {
                    album.stream = status.stream.take();
                    status = album;
                } else {
                    status.album = Some(summary.progress());
                }
            }
        }
        Some(crate::loudness_manager::NativeNormalizationGainPlan::fixed(
            status,
        ))
    }

    /// The tracks of `track`'s album in the playing queue, and the album's
    /// declared track count. Never blocks: when the state lock is busy the last
    /// remembered album is used if it contains this track.
    fn album_members_for(
        &self,
        track: &Track,
    ) -> Option<(Vec<crate::album_loudness::AlbumMemberRef>, usize)> {
        if track.playback_range.is_some() || track.id.is_empty() {
            return None;
        }
        let from_queue = match self.inner.state.try_lock() {
            Ok(state) => crate::album_loudness::queue_album_members(&state.queue, track),
            Err(_) => None,
        };
        if let Some(found) = from_queue {
            if let Ok(mut cache) = self.inner.loudness_album_members.lock() {
                *cache = Some(found.clone());
            }
            return Some(found);
        }
        let cache = self.inner.loudness_album_members.lock().ok()?;
        cache
            .as_ref()
            .filter(|(members, _)| members.iter().any(|member| member.track_id == track.id))
            .cloned()
    }

    /// Album loudness for a local track: the album gain once every track has a
    /// measurement, the "N of M" progress always. Only a track-gain fallback is
    /// replaced; real album analyses and tags keep priority.
    fn with_album_loudness(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        track: &Track,
        result: (f32, crate::loudness_manager::LoudnessStatus),
    ) -> (f32, crate::loudness_manager::LoudnessStatus) {
        let (gain, mut status) = result;
        if settings.mode == crate::loudness::NormalizationMode::Off {
            return (gain, status);
        }
        let Some((members, expected)) = self.album_members_for(track) else {
            return (gain, status);
        };
        let summary = crate::album_loudness::summarize(&self.inner.store, &members, expected);
        if status.status == crate::loudness_manager::LoudnessStatusKind::AlbumFallbackTrack {
            if let Some(album) = crate::album_loudness::album_status(
                settings,
                &summary,
                status.source_resource_key.clone(),
            ) {
                return (album.applied_gain_db as f32, album);
            }
        }
        status.album = Some(summary.progress());
        (gain, status)
    }

    fn native_loudness_plan_for_registered_track(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        track: &Track,
        cancel: Option<watch::Receiver<bool>>,
        opus_decoder_capability: Option<ActiveOpusDecoderCapability>,
    ) -> crate::loudness_manager::NativeNormalizationGainPlan {
        let album_context = self
            .inner
            .loudness_album_context
            .lock()
            .ok()
            .and_then(|context| context.clone());
        self.native_loudness_plan_for_track_context(
            settings,
            track,
            cancel,
            album_context,
            true,
            opus_decoder_capability,
        )
    }

    fn native_loudness_plan_for_track_context(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        track: &Track,
        cancel: Option<watch::Receiver<bool>>,
        album_context: Option<crate::loudness::LoudnessResourceIdentity>,
        clear_active_context_on_mismatch: bool,
        opus_decoder_capability: Option<ActiveOpusDecoderCapability>,
    ) -> crate::loudness_manager::NativeNormalizationGainPlan {
        let Some(path) = track.local_path.as_deref() else {
            return crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                crate::loudness_manager::LoudnessStatus::unavailable(
                    settings.mode,
                    "The active audio resource is not a registered local asset",
                    None,
                ),
            );
        };
        let (start_seconds, end_seconds) = self.source_bounds(track);
        let source = registered_source_with_opus_capability(path, opus_decoder_capability.as_ref());
        self.resolved_native_loudness_plan(
            settings,
            &source,
            track,
            None,
            cancel,
            crate::loudness::AudioRange {
                start_seconds,
                end_seconds,
            },
            album_context,
            clear_active_context_on_mismatch,
        )
    }

    fn schedule_local_tag_verification(
        &self,
        resource: crate::loudness::LoudnessResourceIdentity,
        cancel: Option<watch::Receiver<bool>>,
    ) {
        let store = self.inner.store.clone();
        let memo = self.inner.loudness_verification.clone();
        if !memo
            .begin_tag_verification(&store, &resource)
            .unwrap_or(false)
        {
            return;
        }
        burrata_core::rt::spawn(async move {
            let _ = memo
                .prepare_local_tags(store, resource.clone(), cancel)
                .await;
            memo.finish_tag_verification(&resource);
        });
    }

    fn schedule_local_resource_verification(
        &self,
        resource: crate::loudness::LoudnessResourceIdentity,
        cancel: Option<watch::Receiver<bool>>,
    ) {
        let store = self.inner.store.clone();
        let memo = self.inner.loudness_verification.clone();
        burrata_core::rt::spawn(async move {
            let _ = memo.verify_and_remember(store, resource, cancel).await;
        });
    }

    fn resolved_source_loudness(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        source: &crate::native_output::AudioSource,
        track: &Track,
        station: Option<&RadioStation>,
        cancel: Option<watch::Receiver<bool>>,
        range: crate::loudness::AudioRange,
    ) -> (f32, crate::loudness_manager::LoudnessStatus) {
        let album_context = self
            .inner
            .loudness_album_context
            .lock()
            .ok()
            .and_then(|context| context.clone());
        self.resolved_source_loudness_with_album_context(
            settings,
            source,
            track,
            station,
            cancel,
            range,
            album_context,
            true,
            false,
            true,
        )
    }

    fn resolved_native_loudness_plan(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        source: &crate::native_output::AudioSource,
        track: &Track,
        station: Option<&RadioStation>,
        cancel: Option<watch::Receiver<bool>>,
        range: crate::loudness::AudioRange,
        album_context: Option<crate::loudness::LoudnessResourceIdentity>,
        clear_active_context_on_mismatch: bool,
    ) -> crate::loudness_manager::NativeNormalizationGainPlan {
        let source_route = self.resolved_source_loudness_with_album_context(
            settings,
            source,
            track,
            station,
            cancel.clone(),
            range,
            album_context.clone(),
            clear_active_context_on_mismatch,
            false,
            true,
        );
        if settings.mode == crate::loudness::NormalizationMode::Off {
            return crate::loudness_manager::NativeNormalizationGainPlan::fixed(source_route.1);
        }
        let registered_mono = self
            .inner
            .store
            .get_asset_by_path(&source.input)
            .ok()
            .flatten()
            .filter(|asset| asset.path == source.input && asset.channels == Some(1))
            .is_some_and(|asset| {
                let resource =
                    crate::loudness::LoudnessResourceIdentity::track(&asset.id, &asset.hash, range);
                crate::loudness_manager::cached_record(&self.inner.store, &resource, None)
                    .ok()
                    .flatten()
                    .is_some_and(|record| record.channels == 1)
            });
        if !registered_mono {
            return crate::loudness_manager::NativeNormalizationGainPlan::fixed(source_route.1);
        }
        let stereo_route = self.resolved_source_loudness_with_album_context(
            settings,
            source,
            track,
            station,
            cancel,
            range,
            album_context,
            false,
            true,
            false,
        );
        crate::loudness_manager::NativeNormalizationGainPlan::mono(
            source_route.1,
            Some(stereo_route.1),
        )
    }

    fn resolved_source_loudness_with_album_context(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        source: &crate::native_output::AudioSource,
        track: &Track,
        station: Option<&RadioStation>,
        cancel: Option<watch::Receiver<bool>>,
        range: crate::loudness::AudioRange,
        album_context: Option<crate::loudness::LoudnessResourceIdentity>,
        clear_active_context_on_mismatch: bool,
        web_audio_stereo_route: bool,
        schedule_verification: bool,
    ) -> (f32, crate::loudness_manager::LoudnessStatus) {
        let result = self.resolved_source_loudness_inner(
            settings,
            source,
            track,
            station,
            cancel,
            range,
            album_context,
            clear_active_context_on_mismatch,
            web_audio_stereo_route,
            schedule_verification,
        );
        if station.is_some() {
            return result;
        }
        self.with_album_loudness(settings, track, result)
    }

    fn resolved_source_loudness_inner(
        &self,
        settings: &crate::loudness_manager::LoudnessSettings,
        source: &crate::native_output::AudioSource,
        track: &Track,
        station: Option<&RadioStation>,
        cancel: Option<watch::Receiver<bool>>,
        range: crate::loudness::AudioRange,
        album_context: Option<crate::loudness::LoudnessResourceIdentity>,
        clear_active_context_on_mismatch: bool,
        web_audio_stereo_route: bool,
        schedule_verification: bool,
    ) -> (f32, crate::loudness_manager::LoudnessStatus) {
        use crate::loudness::{GainDecision, MeasurementProvenance, NormalizationMode};
        use crate::loudness_manager::{LoudnessStatus, LoudnessStatusKind};

        let input = source.input.as_str();
        if station.is_some()
            || input.starts_with("http://")
            || input.starts_with("https://")
            || input.starts_with("ytdl://")
        {
            if clear_active_context_on_mismatch {
                if let Ok(mut context) = self.inner.loudness_album_context.lock() {
                    *context = None;
                }
            }
            return if settings.mode == NormalizationMode::Off {
                (0.0, LoudnessStatus::off())
            } else {
                (
                    0.0,
                    LoudnessStatus::unavailable(
                        settings.mode,
                        "This remote or live audio source has no resource-bound measurement",
                        None,
                    ),
                )
            };
        }
        let asset = match self.inner.store.get_asset_by_path(input) {
            Ok(Some(asset)) if asset.path == input => asset,
            _ => {
                if clear_active_context_on_mismatch {
                    if let Ok(mut context) = self.inner.loudness_album_context.lock() {
                        *context = None;
                    }
                }
                return if settings.mode == NormalizationMode::Off {
                    (0.0, LoudnessStatus::off())
                } else {
                    (
                        0.0,
                        LoudnessStatus::unavailable(
                            settings.mode,
                            "This audio source is not a registered local asset",
                            None,
                        ),
                    )
                };
            }
        };
        let range = if is_cropped_chapter_asset(track, &asset) {
            crate::loudness::AudioRange::WHOLE_FILE
        } else {
            range
        };
        let resource = crate::loudness::LoudnessResourceIdentity::track(
            asset.id.clone(),
            asset.hash.clone(),
            range,
        );
        let resource_key = Some(resource.resource_key.clone());
        let is_opus = asset.final_codec.eq_ignore_ascii_case("opus")
            || std::path::Path::new(input)
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| {
                    matches!(value.to_ascii_lowercase().as_str(), "opus" | "webm")
                });
        // Cache lookup compares the full typed resource (including range), so
        // a future range analyzer can authorize only its exact measured cut.
        let cached = crate::loudness_manager::cached_record(&self.inner.store, &resource, None)
            .ok()
            .flatten();
        let album_resource = album_context.clone().filter(|context| {
            context.scope == crate::loudness::ResourceScope::Album
                && context.members.iter().any(|member| {
                    member.asset_id == asset.id
                        && member.file_hash == asset.hash
                        && member.range == range
                })
        });
        if clear_active_context_on_mismatch && album_context.is_some() && album_resource.is_none() {
            if let Ok(mut context) = self.inner.loudness_album_context.lock() {
                if context.as_ref().is_some_and(|current| {
                    Some(current.resource_key.as_str())
                        == album_context
                            .as_ref()
                            .map(|value| value.resource_key.as_str())
                }) {
                    *context = None;
                }
            }
        }
        if settings.mode == NormalizationMode::Off {
            return (0.0, LoudnessStatus::off());
        }
        let album_cached = album_resource.as_ref().and_then(|album_resource| {
            crate::loudness_manager::cached_record(&self.inner.store, album_resource, None)
                .ok()
                .flatten()
        });
        let album_verified = album_resource.as_ref().is_some_and(|album_resource| {
            self.inner
                .loudness_verification
                .is_currently_verified(&self.inner.store, album_resource, album_cached.as_ref())
                .unwrap_or(false)
        });
        if schedule_verification && album_cached.is_some() && !album_verified {
            self.schedule_local_resource_verification(
                album_resource.clone().unwrap(),
                cancel.clone(),
            );
        }
        let track_verified = self
            .inner
            .loudness_verification
            .is_currently_verified(&self.inner.store, &resource, cached.as_ref())
            .unwrap_or(false);
        // A complete programme seal authenticates every member. Album mode
        // can use that analysis on the first start even before a separate
        // per-track tag-verification memo has been populated.
        let verified = track_verified || album_verified;
        if !verified {
            if schedule_verification {
                if cached.is_some() {
                    self.schedule_local_resource_verification(resource.clone(), cancel);
                } else if range == crate::loudness::AudioRange::WHOLE_FILE {
                    self.schedule_local_tag_verification(resource.clone(), cancel);
                }
            }
            return (
                0.0,
                LoudnessStatus::unavailable(
                    settings.mode,
                    if range == crate::loudness::AudioRange::WHOLE_FILE {
                        "Local audio hash has not been verified in this session; normalization is available on the next play"
                    } else if cached.is_some() {
                        "The exact excerpt measurement is awaiting local file verification"
                    } else {
                        "No trusted measurement covers this exact playback range"
                    },
                    resource_key,
                ),
            );
        }
        let decoder_fingerprint = source
            .decoder_hint
            .as_ref()
            .and_then(|hint| hint.decoder_fingerprint.as_deref())
            .filter(|value| {
                value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
        let opus_header_gain_decoder = source.cenc.is_none()
            && !source.input.starts_with("http://")
            && !source.input.starts_with("https://")
            && !source.input.starts_with("ytdl://")
            && source.input == asset.path
            && decoder_fingerprint.is_some()
            && source.decoder_hint.as_ref().is_some_and(|hint| {
                hint.decode_policy
                    == crate::native_output::AudioSourceDecodePolicy::FfmpegOggOpusHeadGain
                    && hint.mime_type.as_deref() == Some("audio/ogg")
                    && hint
                        .codec
                        .as_deref()
                        .is_some_and(|codec| codec.eq_ignore_ascii_case("opus"))
            });
        let track_opus_proof = is_opus
            && decoder_fingerprint.is_some_and(|fingerprint| {
                cached.as_ref().is_some_and(|record| {
                    record
                        .opus_decoder_proofs
                        .iter()
                        .any(|proof| proof.validates_for(&asset.id, &asset.hash, fingerprint))
                })
            });
        let album_opus_proof = is_opus
            && decoder_fingerprint.is_some_and(|fingerprint| {
                album_cached.as_ref().is_some_and(|record| {
                    record
                        .opus_decoder_proofs
                        .iter()
                        .any(|proof| proof.validates_for(&asset.id, &asset.hash, fingerprint))
                })
            });
        if is_opus && (!opus_header_gain_decoder || (!track_opus_proof && !album_opus_proof)) {
            return (
                0.0,
                LoudnessStatus::unavailable(
                    settings.mode,
                    if range != crate::loudness::AudioRange::WHOLE_FILE {
                        "Opus normalization requires a verified whole-file measurement"
                    } else if !opus_header_gain_decoder {
                        "This playback started without a verified Opus decoder. After successful analysis, replay the track to enable normalization."
                    } else {
                        "This Opus measurement lacks proof for the active decoder; analyze the local track again"
                    },
                    resource_key,
                ),
            );
        }
        // A current analysis proof is per resource and decoder. Never use an
        // older Opus track/album LUFS or peak simply because another resource
        // (or another member in the programme) was analyzed by this decoder.
        let cached = if is_opus && !track_opus_proof {
            None
        } else {
            cached
        };
        let album_cached = if is_opus && !album_opus_proof {
            None
        } else {
            album_cached
        };
        let album_verified = album_verified && (!is_opus || album_opus_proof);
        let tags = self
            .inner
            .loudness_verification
            .cached_tags(&self.inner.store, &resource)
            .ok()
            .flatten()
            .filter(|tags| tags.applies_to_range(range));
        if tags.is_none()
            && range == crate::loudness::AudioRange::WHOLE_FILE
            && schedule_verification
        {
            // A verified analysis can be used immediately, while a bounded
            // tag read prepares valid ReplayGain/R128 metadata for the next
            // play. This never changes the active gain mid-track.
            self.schedule_local_tag_verification(resource.clone(), cancel.clone());
        }
        let policy = match settings.gain_policy() {
            Ok(policy) => policy,
            Err(_) => {
                return (
                    0.0,
                    LoudnessStatus::unavailable(
                        settings.mode,
                        "Loudness settings are invalid",
                        resource_key,
                    ),
                )
            }
        };
        let exact_true_peak = cached
            .as_ref()
            .and_then(|record| record.playback_true_peak_bound_dbtp(web_audio_stereo_route))
            .or_else(|| {
                album_verified
                    .then_some(album_cached.as_ref())
                    .flatten()
                    .and_then(|record| record.playback_true_peak_bound_dbtp(web_audio_stereo_route))
            });
        let track_tag = tags.as_ref().and_then(|tags| tags.track_replaygain);
        let album_tag = tags.as_ref().and_then(|tags| {
            tags.album_identity_matches(track.album.as_deref(), track.album_artist.as_deref())
                .then_some(tags.album_replaygain)
                .flatten()
        });

        let track_decision = || {
            local_track_normalization_decision(
                tags.as_ref(),
                is_opus,
                range,
                exact_true_peak,
                opus_header_gain_decoder,
                cached.as_ref(),
                policy,
                NormalizationMode::Track,
                web_audio_stereo_route,
            )
        };
        let selected = match settings.mode {
            NormalizationMode::Off => None,
            NormalizationMode::Track => {
                track_decision().map(|(gain, source)| (gain, source, LoudnessStatusKind::Applied))
            }
            NormalizationMode::Album => {
                if album_verified {
                    album_cached.as_ref().and_then(|record| {
                        let integrated = if web_audio_stereo_route {
                            record.playback_integrated_lufs_for_route(true)?
                        } else {
                            record.playback_integrated_lufs_for_route(false)?
                        };
                        match (crate::loudness::LoudnessMeasurement {
                            integrated_lufs: integrated,
                            true_peak_dbtp: None,
                        })
                        .decide_gain_with_output_peak_bound(
                            record.playback_true_peak_bound_dbtp(web_audio_stereo_route),
                            policy,
                            NormalizationMode::Album,
                        ) {
                            GainDecision::ApplyDb(gain) => {
                                Some((gain, record.provenance, LoudnessStatusKind::Applied))
                            }
                            _ => None,
                        }
                    })
                } else if is_opus
                    && tags
                        .as_ref()
                        .is_some_and(crate::loudness_analysis::opus_comment_schemes_are_mixed)
                {
                    if settings.album_track_fallback {
                        track_decision().map(|(gain, source)| {
                            (gain, source, LoudnessStatusKind::AlbumFallbackTrack)
                        })
                    } else {
                        None
                    }
                } else if is_opus
                    && tags
                        .as_ref()
                        .is_some_and(|tags| tags.opus_r128_album_tag_present)
                {
                    let opus_tags = tags.as_ref().expect("presence checked above");
                    if !opus_r128_album_context_matches(
                        opus_tags,
                        track,
                        album_resource.as_ref(),
                        &asset.id,
                        &asset.hash,
                        range,
                    ) {
                        None
                    } else {
                        match crate::loudness_analysis::decide_verified_opus_r128_tag(
                            opus_tags,
                            true,
                            true,
                            range,
                            exact_true_peak,
                            opus_header_gain_decoder,
                            policy,
                            NormalizationMode::Album,
                        ) {
                            GainDecision::ApplyDb(gain) => Some((
                                gain,
                                MeasurementProvenance::OpusR128Album,
                                LoudnessStatusKind::Applied,
                            )),
                            _ => None,
                        }
                    }
                } else if let Some(tags) = album_tag {
                    match tags.decide_gain_with_true_peak(policy, NormalizationMode::Album, None) {
                        GainDecision::ApplyDb(gain) => Some((
                            gain,
                            MeasurementProvenance::ReplayGainAlbum,
                            LoudnessStatusKind::Applied,
                        )),
                        _ => None,
                    }
                } else if settings.album_track_fallback {
                    track_decision().map(|(gain, source)| {
                        (gain, source, LoudnessStatusKind::AlbumFallbackTrack)
                    })
                } else {
                    None
                }
            }
        };
        if let Some((gain, source, status)) = selected {
            let safety_record = if settings.mode == NormalizationMode::Album
                && status == LoudnessStatusKind::Applied
                && album_verified
            {
                album_cached.as_ref()
            } else {
                cached.as_ref()
            };
            let requested_gain = match source {
                MeasurementProvenance::ReplayGainTrack => {
                    track_tag.map(|tag| tag.gain_db + policy.target_lufs + 18.0)
                }
                MeasurementProvenance::ReplayGainAlbum => None,
                MeasurementProvenance::OpusR128Track => tags
                    .as_ref()
                    .and_then(|tags| tags.opus_r128_track_gain_db)
                    .map(|gain| gain + policy.target_lufs + 23.0),
                MeasurementProvenance::OpusR128Album => tags
                    .as_ref()
                    .and_then(|tags| tags.opus_r128_album_gain_db)
                    .map(|gain| gain + policy.target_lufs + 23.0),
                _ => safety_record
                    .and_then(|record| record.integrated_lufs)
                    .map(|integrated| policy.target_lufs - integrated),
            };
            let channel_safety_limited = safety_record.is_some_and(|record| {
                let Some(bound) = record.playback_true_peak_bound_dbtp(web_audio_stereo_route)
                else {
                    return false;
                };
                let cap = policy.ceiling_dbtp - bound;
                record.uses_conservative_channel_sum_bound(web_audio_stereo_route)
                    && requested_gain.is_some_and(|requested| requested > cap + 0.01)
                    && (gain - cap).abs() <= 0.01
            });
            let selected_resource_key = if settings.mode == NormalizationMode::Album
                && status == LoudnessStatusKind::Applied
                && album_verified
            {
                album_resource
                    .as_ref()
                    .map(|album_resource| album_resource.resource_key.clone())
                    .unwrap_or_else(|| resource.resource_key.clone())
            } else {
                resource.resource_key.clone()
            };
            return (
                gain as f32,
                LoudnessStatus {
                    mode: settings.mode,
                    status,
                    applied_gain_db: gain,
                    measurement_source: Some(source),
                    reason: match (
                        status == LoudnessStatusKind::AlbumFallbackTrack,
                        channel_safety_limited,
                    ) {
                        (true, true) => Some("Album measurement unavailable; using track measurement. Gain was limited to prevent overload when mixing channels".to_owned()),
                        (true, false) => Some("Album measurement unavailable; using track measurement".to_owned()),
                        (false, true) => Some("Gain was limited to prevent overload when mixing channels".to_owned()),
                        (false, false) => None,
                    },
                    source_resource_key: Some(selected_resource_key),
                    stream: None,
                    album: None,
                },
            );
        }
        let mono_stereo_analysis_missing = web_audio_stereo_route
            && match settings.mode {
                NormalizationMode::Off => false,
                NormalizationMode::Track => {
                    track_tag.is_none()
                        && cached.as_ref().is_some_and(|record| {
                            record.channels == 1 && record.stereo_mix_integrated_lufs.is_none()
                        })
                }
                NormalizationMode::Album if album_verified => {
                    album_tag.is_none()
                        && album_cached.as_ref().is_some_and(|record| {
                            record.channels == 1 && record.stereo_mix_integrated_lufs.is_none()
                        })
                }
                NormalizationMode::Album if settings.album_track_fallback => {
                    track_tag.is_none()
                        && cached.as_ref().is_some_and(|record| {
                            record.channels == 1 && record.stereo_mix_integrated_lufs.is_none()
                        })
                }
                NormalizationMode::Album => false,
            };
        (
            0.0,
            LoudnessStatus::unavailable(
                settings.mode,
                if mono_stereo_analysis_missing {
                    "Analyze this mono track again for stereo playback"
                } else if settings.mode == NormalizationMode::Album {
                    "No trusted album measurement is available"
                } else {
                    "No trusted measurement is available for this audio resource"
                },
                resource_key,
            ),
        )
    }

    /// Release unresolved CENC source leases owned by superseded requests.
    /// A new playback generation or pause/stop invalidation should call this
    /// alongside cancellation of resolver and WebView transport work.
    pub fn cancel_pending_native_sources_older_than(&self, generation: u64) -> usize {
        self.inner
            .pending_native_sources
            .lock()
            .map(|mut pending| purge_pending_native_sources_older_than(&mut pending, generation))
            .unwrap_or(0)
    }

    /// Provider-session changes invalidate every pending resolved source.
    pub fn cancel_all_pending_native_sources(&self) -> usize {
        self.inner
            .pending_native_sources
            .lock()
            .map(|mut pending| {
                let count = pending.len();
                pending.clear();
                count
            })
            .unwrap_or(0)
    }
    /// Select the previously active engine's complete session. The engine key
    /// becomes the durable migration receipt in the same SQLite transaction.
    /// Legacy browser storage is deliberately left intact for interrupted retries.
    pub async fn migrate_native_playback(&self, legacy: Value) -> Result<Value, String> {
        // A staged restore is installed before a new PlaybackService is built.
        migrate_only_if_pending(
            &self.inner.migration_pending,
            || self.snapshot(),
            self.migrate_pending_native_playback(legacy),
        )
        .await
    }

    async fn migrate_pending_native_playback(&self, legacy: Value) -> Result<Value, String> {
        let _commands = self.inner.commands.lock().await;
        let _persistence = self
            .inner
            .persistence
            .lock()
            .map_err(|_| "Playback persistence unavailable")?;
        if !crate::native_session_migration::needs_legacy_session(&self.inner.store)? {
            return Ok(self.snapshot());
        }
        if legacy.is_null() {
            return Ok(json!({"migrationRequired":true}));
        }
        if legacy.get("queueManifestRefs").is_some() {
            return Err(
                "Library manifests cannot be supplied by a legacy playback checkpoint".into(),
            );
        }
        let (queue, session) = engine_switch_checkpoint(&legacy, &self.inner.store)?;
        let mut restored = State::for_store(&self.inner.store);
        let mut saved = session.clone();
        merge_persisted_queue(&mut saved, &queue)?;
        restore_view_state(&mut restored, &saved, &self.inner.store)?;
        // The stations dropped on the way in are not written either.
        let (queue, session) =
            if restored.queue.len() < queue["tracks"].as_array().map_or(0, Vec::len) {
                restored.backup_checkpoint_values()
            } else {
                (queue, session)
            };
        crate::native_session_migration::commit(&self.inner.store, &queue, &session)?;
        *self
            .inner
            .state
            .lock()
            .map_err(|_| "Playback state unavailable")? = restored;
        self.inner.migration_pending.store(false, Ordering::Release);
        // Publish after releasing persistence: publish itself checkpoints state.
        drop(_persistence);
        self.publish();
        Ok(self.snapshot())
    }

    /// Serialize a background file replacement with playback ownership. A new
    /// play request cannot acquire this recording between this check and commit.
    pub fn commit_background_upgrade(
        &self,
        asset: &burrata_core::models::LocalAsset,
        job: &burrata_core::models::DownloadJob,
    ) -> Result<burrata_core::models::LocalAsset, String> {
        let state = self
            .inner
            .state
            .lock()
            .map_err(|_| "Playback ownership is unavailable")?;
        if self.recording_in_use_locked(&state, &asset.recording_id)? {
            return Err(
                "Lossless upgrade needs review because this recording became active".into(),
            );
        }
        self.inner.store.finish_download(job, asset)
    }
    fn recording_in_use_locked(&self, state: &State, recording_id: &str) -> Result<bool, String> {
        if !self.native_enabled() {
            return Ok(true);
        }
        if matches!(state.status.as_str(), "idle" | "failed") {
            return Ok(false);
        }
        match state.track() {
            Some(track) => Ok(self.inner.store.recording_id(&track.id)? == recording_id),
            None => Ok(false),
        }
    }
    pub fn recording_in_use(&self, recording_id: &str) -> Result<bool, String> {
        let state = self
            .inner
            .state
            .lock()
            .map_err(|_| "Playback ownership is unavailable")?;
        self.recording_in_use_locked(&state, recording_id)
    }

    /// Start the lazy display-artist lookup for queued YouTube rows without
    /// one. Every host (app, daemon, Android) calls this once after building
    /// the engine, so they share the code and the persisted results.
    pub fn start_youtube_display_resolver(
        self: &Arc<Self>,
        discovery: Arc<burrata_providers::discovery::DiscoveryService>,
    ) {
        use burrata_providers::youtube_display_resolver as resolver;
        let (for_targets, for_apply) = (self.clone(), self.clone());
        resolver::start(
            self.inner.store.clone(),
            discovery,
            Arc::new(move || for_targets.youtube_display_targets(resolver::AHEAD)),
            Arc::new(move |target, resolution| {
                for_apply.apply_youtube_display_artist(target, resolution)
            }),
        );
    }

    /// The playing queue row and the next few YouTube rows that have no artist
    /// and have not been given a display artist (current row first).
    pub fn youtube_display_targets(
        &self,
        ahead: usize,
    ) -> Vec<burrata_providers::youtube_display_resolver::Target> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.station.is_some() {
            return Vec::new();
        }
        state
            .queue
            .iter()
            .skip(state.index)
            .take(ahead + 1)
            .filter(|track| {
                burrata_providers::youtube_display_resolver::wants_display_artist(
                    &state.display_track(track),
                )
            })
            .map(burrata_providers::youtube_display_resolver::target_of)
            .collect()
    }

    /// Revalidate the lookup against live metadata and decorate snapshots only.
    pub fn apply_youtube_display_artist(
        &self,
        target: &burrata_providers::youtube_display_resolver::Target,
        resolution: &burrata_providers::youtube_display_resolver::Resolution,
    ) -> bool {
        let changed = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let changed = state.overlay(target, resolution);
            // Display-only overlay: the queue's structural revision (its
            // identity and order) is deliberately not bumped.
            if changed {
                state.revision += 1;
            }
            changed
        };
        if changed {
            self.publish();
        }
        changed
    }

    // Explicit reads should not be quantized to the broadcast cadence.
    // Leave the shared state, revisions and subscribers untouched.
    fn refresh_position(&self, state: &State, value: &mut Value) {
        if self.native_enabled()
            && matches!(state.status.as_str(), "playing" | "paused" | "buffering")
        {
            if let Some(seconds) = self.inner.output.current_position(state.generation) {
                value["positionSampledAtMs"] = json!(system_time_ms());
                let position = (seconds - state.offset).max(0.);
                value["position"] = json!(position);
                value["chapter"] = state.chapter_at(position);
            }
        }
    }

    pub fn snapshot(&self) -> Value {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut value = state.snapshot_with_failure_history(self.native_enabled(), true);
        hydrate_view_snapshot(&state, &self.inner.store, &mut value);
        self.refresh_position(&state, &mut value);
        value
    }

    /// Persist and return an authoritative, unpaged native playback checkpoint.
    /// WebView queue collection belongs to the frontend; when WebView is active,
    /// this reports that engine and revisions without exporting the native
    /// service's stale or partial queue as a replacement.
    pub fn checkpoint_for_backup(&self) -> Result<PlaybackBackupCheckpoint, String> {
        if self.inner.migration_pending.load(Ordering::Acquire) {
            return Err("Native playback session migration is pending".into());
        }
        if !self.saved_queue_is_read() {
            return Err("The saved playback queue could not be read yet. Try again".into());
        }
        let _persistence = self
            .inner
            .persistence
            .lock()
            .map_err(|_| "Playback persistence unavailable")?;
        let native = self.native_enabled();
        let (revision, queue_revision, queue, session, session_key) = {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| "Playback state unavailable")?;
            if !native {
                return Ok(PlaybackBackupCheckpoint {
                    engine: "webview".into(),
                    revision: state.revision,
                    queue_revision: state.queue_revision,
                    queue: None,
                    session: None,
                });
            }
            directory_radio::mark_unsaved(&self.inner.store, &mut state);
            let (queue, session) = state.backup_checkpoint_values();
            (
                state.revision,
                state.queue_revision,
                queue,
                session,
                persisted_session_key(&state),
            )
        };
        self.inner.store.save_playback_checkpoint_and_engine(
            Some(&queue),
            Some(&session),
            Some(&json!("native")),
        )?;
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| "Playback state unavailable")?;
        if state.queue_revision == queue_revision {
            state.persisted_queue_revision = Some(queue_revision);
        }
        if persisted_session_key(&state) == session_key {
            state.persisted_session = Some(session_key);
        }
        Ok(PlaybackBackupCheckpoint {
            engine: "native".into(),
            revision,
            queue_revision,
            queue: Some(queue),
            session: Some(session),
        })
    }

    fn local_grid(&self, generation: u64, asset: String, limit: usize) -> LocalGrid {
        let Ok(mut slot) = self.inner.local_beats.lock() else {
            return LocalGrid::default();
        };
        // A seek may reuse a grid only for unchanged bytes and reset clock.
        let Ok(version) = self.inner.store.asset_beat_version(&asset) else {
            return LocalGrid::default();
        };
        let same = slot.matches_audio(&asset, &version);
        let known = same.then(|| slot.grid.clone()).flatten();
        if slot.running {
            return LocalGrid {
                pending: known.is_some(),
                grid: known,
            };
        }
        if same
            && (slot.serves(limit)
                || slot.generation == generation
                    && slot
                        .retry_after
                        .is_some_and(|at| at > std::time::Instant::now()))
        {
            return LocalGrid {
                grid: known,
                pending: false,
            };
        }
        if !crate::stream_ahead::beat_visible(generation) {
            return LocalGrid {
                pending: known.is_some(),
                grid: known,
            };
        }
        // The setting moved to a longer context: the grid stays until the new one is there.
        *slot = LocalBeats {
            generation,
            version: version.clone(),
            asset: asset.clone(),
            retry_after: None,
            running: true,
            asked: known.as_ref().map_or(0, |_| slot.asked),
            grid: known.clone(),
        };
        let inner = self.inner.clone();
        if std::thread::Builder::new()
            .name("song-beats".into())
            .stack_size(8 << 20)
            .spawn(move || {
                crate::stream_ahead::lower_priority();
                // The decoder can produce thousands of blocks per second.
                // Avoid cloning settings or locking playback state per block.
                let checked = std::cell::Cell::new(None::<std::time::Instant>);
                let active = || {
                    if checked
                        .get()
                        .is_some_and(|at| at.elapsed().as_millis() < 100)
                    {
                        return true;
                    }
                    let valid = crate::stream_ahead::beat_visible(generation)
                        && inner.observed_analysis.model_context().is_some()
                        && inner.state.lock().is_ok_and(|s| {
                            s.generation == generation
                                && s.status == "playing"
                                && s.quality["assetId"].as_str() == Some(asset.as_str())
                        });
                    if valid {
                        checked.set(Some(std::time::Instant::now()))
                    }
                    valid
                };
                let grid = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::stream_analysis::registered_grid(
                        &inner.store,
                        &asset,
                        Some(limit),
                        &active,
                    )
                }))
                .ok()
                .flatten();
                checked.set(None);
                let current = active()
                    && inner.store.asset_beat_version(&asset).ok().as_ref() == Some(&version);
                let mut slot = inner.local_beats.lock().unwrap();
                slot.running = false;
                if current {
                    slot.finish(grid, limit, std::time::Instant::now());
                }
            })
            .is_err()
        {
            slot.running = false
        }
        LocalGrid {
            pending: known.is_some(),
            grid: known,
        }
    }

    /// Lyrics of the playing radio song are on a screen for the next half minute.
    pub fn radio_lyrics_shown(&self) {
        self.inner.output.tap().radio_lyrics.renew();
    }

    /// Estimate BPM and provisional key only from the current native playback
    /// generation. These are ephemeral display values, never Track metadata.
    /// `beats` says a beat view is open. Tempo runs for "Show live BPM" or for
    /// beat detection with such a view; key only for "Show live key".
    pub async fn live_playback_estimates(
        &self,
        beats: bool,
    ) -> Result<Option<LivePlaybackEstimates>, String> {
        let settings = self.inner.store.playback_settings()?;
        let demand = crate::beat_detection::live_demand(&settings, beats);
        if !self.native_enabled() || demand.is_empty() {
            return Ok(None);
        }
        let (generation, seek_serial, track_id, asset) = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.status != "playing" {
                return Ok(None);
            }
            let Some(track) = state.track() else {
                return Ok(None);
            };
            let asset = (state.quality["sourceKind"] == "localAsset"
                && track.playback_range.is_none())
            .then(|| state.quality["assetId"].as_str().map(str::to_owned))
            .flatten();
            (state.generation, state.seek_serial, track.id.clone(), asset)
        };
        let whole_file = asset.is_some();
        let LocalGrid {
            grid: beat_grid,
            pending: beat_grid_pending,
        } = asset
            .filter(|_| demand.uses_model())
            .zip(settings.beat_detection_mode.model_context())
            .map(|(id, limit)| self.local_grid(generation, id, limit))
            .unwrap_or_default();
        let beat_grid_for =
            (beat_grid.is_some() && !beat_grid_pending).then_some(settings.beat_detection_mode);
        let tap = self.inner.output.tap();
        let delay = tap.radio_delay.get(generation);
        let delay_id = delay.as_ref().map(|d| d.id);
        // Radio without a delay, and any stream that gets no whole-song beats.
        let live = (delay.is_none()
            && demand.uses_model()
            && !whole_file
            && tap.radio_delay.seconds(generation) == 0
            && (tap.radio_delay.undelayed_station(generation) || !tap.ahead.covers(generation)))
        .then(|| tap.radio_delay.live_beats(generation));
        let least = if live.is_some() { 6.0 } else { 8.0 };
        if delay.is_none() && tap.available_seconds(generation) < least {
            return Ok(beat_grid.map(|grid| LivePlaybackEstimates {
                beat_grid: Some(grid),
                beat_grid_for,
                beat_silent: false,
                bpm: None,
                key: None,
            }));
        }
        let Some(worker_permit) = crate::live_analysis_gate::try_acquire() else {
            return Ok(None);
        };

        let analysis_track = track_id.clone();
        let analyzed = tokio::task::spawn_blocking(move || {
            let _worker_permit = worker_permit;
            if let Some(delay) = delay {
                let w = delay.read(12);
                if demand.uses_model() {
                    delay
                        .model
                        .schedule(&w, tap.radio_delay.seconds(generation), generation);
                }
                let rate = f64::from(w.rate);
                let c = u64::from(w.channels);
                let now = w.base_seconds + w.audible_frame as f64 / rate;
                // Keep the grid centred near what is heard. Using all ten
                // future seconds in a twelve-second fit can switch songs
                // while the listener still hears the previous one.
                let end = w.end_frame.min(w.audible_frame + 6 * u64::from(w.rate));
                let ahead = (end - w.audible_frame) as f64 / rate;
                let start = end
                    .saturating_sub(12 * u64::from(w.rate))
                    .max(w.first_frame);
                let samples = &w.samples
                    [((start - w.first_frame) * c) as usize..((end - w.first_frame) * c) as usize];
                if end - start < 8 * u64::from(w.rate) {
                    return None;
                }
                let tempo = demand.tempo.map(|mode| {
                    let owner = crate::live_bpm::WindowOwner {
                        generation,
                        seek_serial,
                        track_id: analysis_track,
                        segment: delay.id,
                        rate: w.rate,
                        channels: w.channels,
                    };
                    let mut history = tap.rolling_bpm.lock().unwrap_or_else(|e| e.into_inner());
                    crate::beat_detection::detect_live_tempo(
                        mode,
                        Some((&delay.model, w.audible_frame)),
                        &mut history,
                        owner,
                        end * c,
                        samples,
                    )
                });
                let crate::beat_detection::Detection {
                    estimate: mut bpm,
                    fitted: trailing_grid,
                    model,
                } = tempo.unwrap_or_default();
                let epoch = bpm.as_mut().map(|b| {
                    if !model {
                        b.last_beat_ago_ms = b
                            .last_beat_ago_ms
                            .map(|age| (age - ahead * 1000.).rem_euclid(60000. / b.bpm));
                    }
                    delay.change.lock().unwrap().observe(
                        now,
                        b.bpm,
                        trailing_grid && b.confidence >= 0.63,
                    )
                });
                let heard = &w.samples[..((w.audible_frame - w.first_frame) * c) as usize];
                let key = demand
                    .key
                    .then(|| crate::live_key::estimate_interleaved_pcm(heard, w.rate, w.channels))
                    .flatten();
                return Some((bpm, key, Some(now), trailing_grid, epoch, model));
            }
            let seconds = tap
                .available_seconds(generation)
                .min(crate::live_bpm::LIVE_BPM_WINDOW_SECONDS as f64)
                .floor();
            if seconds < least {
                return None;
            }
            // The light method and the key need more.
            let enough = seconds >= 8.0;
            let crate::pcm_tap::CaptureSnapshot {
                sample_rate,
                channels,
                samples,
                playback_end_position_seconds: window_end_seconds,
                received,
                segment,
                ..
            } = tap.request_snapshot(generation, seconds).ok()?;
            let tempo = demand.tempo.map(|mode| {
                let owner = crate::live_bpm::WindowOwner {
                    generation,
                    seek_serial,
                    track_id: analysis_track,
                    segment,
                    rate: sample_rate,
                    channels,
                };
                let light = if enough {
                    let mut history = tap.rolling_bpm.lock().unwrap_or_else(|e| e.into_inner());
                    crate::beat_detection::detect_live_tempo(
                        mode,
                        None,
                        &mut history,
                        owner.clone(),
                        received,
                        &samples,
                    )
                } else {
                    Default::default()
                };
                let fitted = light.estimate.as_ref().filter(|_| light.fitted);
                live.and_then(|beats| beats.hear(&owner, received, &samples, fitted))
                    .map_or(light, |estimate| crate::beat_detection::Detection {
                        estimate: Some(estimate),
                        fitted: true,
                        model: true,
                    })
            });
            let crate::beat_detection::Detection {
                estimate: bpm,
                fitted: trailing_grid,
                model,
            } = tempo.unwrap_or_default();
            let key = (demand.key && enough)
                .then(|| crate::live_key::estimate_interleaved_pcm(&samples, sample_rate, channels))
                .flatten();
            Some((bpm, key, window_end_seconds, trailing_grid, None, model))
        })
        .await
        .map_err(|error| format!("Live BPM analysis worker failed: {error}"))?;
        let Some((bpm, key, window_end_seconds, trailing_grid, radio_beat_epoch, model_grid)) =
            analyzed
        else {
            return Ok(None);
        };
        if self
            .inner
            .output
            .tap()
            .radio_delay
            .get(generation)
            .map(|d| d.id)
            != delay_id
        {
            return Ok(None);
        }
        let beat_silent = model_grid && bpm.is_none();
        if bpm.is_none() && key.is_none() && beat_grid.is_none() && !beat_silent {
            return Ok(None);
        }

        // A setting turned off while the analysis ran drops that result.
        let demand =
            crate::beat_detection::live_demand(&self.inner.store.playback_settings()?, beats);
        if model_grid && !demand.uses_model() {
            return Ok(None);
        }
        let bpm = bpm.filter(|_| demand.tempo.is_some());
        let key = key.filter(|_| demand.key);
        let beat_grid = beat_grid.filter(|_| demand.uses_model());
        if !self.native_enabled()
            || (bpm.is_none() && key.is_none() && beat_grid.is_none() && !beat_silent)
        {
            return Ok(None);
        }
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.status != "playing"
            || state.generation != generation
            || state.seek_serial != seek_serial
            || state.track().map(|track| track.id.as_str()) != Some(track_id.as_str())
        {
            return Ok(None);
        }
        Ok(Some(LivePlaybackEstimates {
            beat_grid,
            beat_grid_for,
            beat_silent,
            bpm: bpm.map(|estimate| LiveBpmPlaybackEstimate {
                model_grid,
                radio_beat_epoch,
                trailing_grid: Some(trailing_grid),
                window_end_seconds,
                generation,
                seek_serial,
                track_id: track_id.clone(),
                estimate,
            }),
            key: key.map(|estimate| LiveKeyPlaybackEstimate {
                generation,
                seek_serial,
                track_id,
                estimate,
            }),
        }))
    }

    /// Installed-artifact proof: inspect only explicitly marked synthetic audio
    /// after the real output callback consumed it. No PCM leaves the process.
    pub async fn inspect_native_output(&self) -> Result<Value, String> {
        if std::env::var("BURRATA_NATIVE_OUTPUT_QUALIFICATION").as_deref() != Ok("1") {
            return Err("Native output qualification is disabled".into());
        }
        let (generation, track_id, serial) = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| "Playback state unavailable")?;
            let track = state.track().ok_or("No active synthetic fixture")?;
            if state.status != "playing"
                || track.provider != "local"
                || track.provenance["synthetic"] != true
            {
                return Err(
                    "Native output qualification requires a playing synthetic local fixture".into(),
                );
            }
            (state.generation, track.id.clone(), state.seek_serial)
        };
        let tap = self.inner.output.tap();
        let (rate, channels, pcm) =
            burrata_core::rt::spawn_blocking(move || tap.capture_pcm(generation, 3.0))
                .await
                .map_err(|_| "Native output probe failed")??;
        let state = self
            .inner
            .state
            .lock()
            .map_err(|_| "Playback state unavailable")?;
        if state.generation != generation
            || state.seek_serial != serial
            || state.track().map(|t| &t.id) != Some(&track_id)
        {
            return Err("Native output owner changed during qualification".into());
        }
        let mut measurements = Vec::new();
        for channel in 0..channels as usize {
            let samples: Vec<f32> = pcm
                .iter()
                .skip(channel)
                .step_by(channels as usize)
                .copied()
                .collect();
            let energy = samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>()
                / samples.len().max(1) as f64;
            let tone = |hz: f64| {
                let (mut re, mut im) = (0.0, 0.0);
                for (i, sample) in samples.iter().enumerate() {
                    let phase = std::f64::consts::TAU * hz * i as f64 / rate as f64;
                    re += f64::from(*sample) * phase.cos();
                    im += f64::from(*sample) * phase.sin();
                }
                2.0 * re.hypot(im) / samples.len().max(1) as f64
            };
            measurements
                .push(json!({"rms":energy.sqrt(),"tone440":tone(440.0),"tone660":tone(660.0)}));
        }
        Ok(
            json!({"engine":"native","trackId":track_id,"generation":generation,"seekSerial":serial,
            "position":state.position,"sampleRate":rate,"channels":channels,
            "capturedSeconds":pcm.len() as f64 / rate as f64 / channels as f64,"measurements":measurements,
            "evidence":"PCM consumed by the Native output mixer"}),
        )
    }

    /// Record only during this call. Calibration holds the music decoder
    /// on the existing device mixer until the recording guard drops.
    pub async fn measure_output_delay(&self, signal: bool) -> Result<Value, String> {
        use crate::output_delay as od;
        if !self.native_enabled() {
            return Err("Measuring needs playback from this app".into());
        }
        let snapshot_state = |inner: &Self| {
            let state = inner.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                state.status == "playing",
                state.generation,
                state.seek_serial,
            )
        };
        let (playing, generation, seek_serial) = snapshot_state(self);
        if !playing && !signal {
            return Err("Play some music, then measure".into());
        }
        let service = self.clone();
        let measured = tokio::task::spawn_blocking(move || {
            od::measure_native(&service.inner.output, generation, signal)
        })
        .await
        .map_err(|error| format!("Output delay measurement failed: {error}"))?;
        let (still_playing, g2, s2) = snapshot_state(self);
        if still_playing != playing || g2 != generation || s2 != seek_serial {
            return Err("Playback changed during the measurement — try again".into());
        }
        measured
    }

    /// Compatibility getter for clients that still request only live BPM.
    pub async fn live_bpm(&self) -> Result<Option<LiveBpmPlaybackEstimate>, String> {
        if !self.inner.store.playback_settings()?.live_bpm_enabled {
            return Ok(None);
        }
        Ok(self
            .live_playback_estimates(false)
            .await?
            .and_then(|estimates| estimates.bpm))
    }
    pub fn cached_stream_analysis(
        &self,
        track_id: &str,
        generation: u64,
    ) -> Option<crate::stream_analysis::WholeTrackAnalysis> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.generation != generation || state.track()?.id != track_id {
            return None;
        }
        let server = crate::observed_analysis::server_identity(&state.quality);
        let candidate = state.candidate.as_ref().or(server.as_ref());
        let variant =
            crate::stream_analysis::StreamAudioVariant::from_resolver_quality(&state.quality);
        let resource = crate::observed_analysis::resource_for_variant(
            state.track()?,
            candidate,
            variant.as_ref(),
        )?;
        let session = if state.station.is_none() {
            self.inner
                .observed_analysis
                .session_cached(generation, state.track()?, candidate)
        } else {
            None
        };
        let duration = state.duration;
        drop(state);
        self.inner
            .observed_analysis
            .cached_resource(&resource)
            .filter(|r| {
                duration <= 0.
                    || crate::stream_analysis::cache_duration_matches(
                        &resource,
                        duration,
                        r.duration_seconds,
                    )
            })
            .or(session)
    }

    pub fn observed_analysis_manager(&self) -> Arc<crate::observed_analysis::ObservedAnalysis> {
        self.inner.observed_analysis.clone()
    }

    /// Return bounded summaries; raw audio stays in the native tap worker.
    pub fn waveform_snapshot(
        &self,
        start_seconds: f64,
        duration_seconds: f64,
    ) -> Result<crate::pcm_tap::ObservedWaveform, String> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let generation = state.generation;
        drop(state);
        let tap = self.inner.output.tap();
        let mut result =
            tap.waveform_snapshot_range(generation, start_seconds, duration_seconds, 1200)?;
        tap.ahead.attach(&mut result, start_seconds);
        Ok(result)
    }

    fn snapshot_without_queue(&self) -> Value {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut value = state.snapshot(self.native_enabled(), false);
        self.refresh_position(&state, &mut value);
        value
    }
    /// A bounded queued command has at most 500 tracks; capture all occurrence IDs
    /// atomically rather than accidentally truncating its receipt to a 200-row page.
    pub fn queued_playback_acceptance(&self) -> Value {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        json!({"queuedOperationId":state.queued_operation_id,"queueRevision":state.queue_revision,"queueEntryIds":state.entries,"generation":state.generation,"trackIds":state.queue.iter().map(|t|t.id.as_str()).collect::<Vec<_>>()})
    }

    /// Keep a CENC-capable resolved source in Rust and return only a short-lived
    /// opaque handle to the UI. Dropping expired/evicted source records releases
    /// their relay leases and key material.
    pub fn register_native_resolved_source(
        self: &Arc<Self>,
        source_generation: u64,
        track: &Track,
        explicit_source: bool,
        resolved: burrata_providers::playback_sources::ResolvedSource,
    ) -> Result<String, String> {
        let candidate = resolved
            .candidate
            .as_ref()
            .ok_or("Native lossless source has no verified candidate")?;
        let matching_level = self
            .inner
            .store
            .playback_settings()
            .map_err(|_| "Playback matching policy unavailable")?
            .matching_level;
        if source_generation == 0
            || track.id.trim().is_empty()
            || track.id.len() > 200
            || track.id.chars().any(char::is_control)
            || resolved_match_level(&resolved) != Some(matching_level)
            || candidate.provider != "monochrome"
            || !resolved
                .source
                .cenc
                .as_ref()
                .is_some_and(|cenc| cenc.has_registered_lease_for_input(&resolved.source.input))
            || resolved.station.is_some()
        {
            return Err("Resolved source is not eligible for native lossless handoff".into());
        }
        let now = Instant::now();
        let mut pending = self
            .inner
            .pending_native_sources
            .lock()
            .map_err(|_| "Native playback source registry unavailable")?;
        pending.retain(|_, source| source.expires_at > now);
        if pending.len() >= MAX_PENDING_NATIVE_SOURCES {
            return Err("Native playback source handoff capacity is full".into());
        }
        let handle = uuid::Uuid::new_v4().to_string();
        let expires_at = now + PENDING_NATIVE_SOURCE_TTL;
        pending.insert(
            handle.clone(),
            PendingNativeSource {
                source_generation,
                request_track: track.clone(),
                explicit_source,
                matching_level,
                expires_at,
                resolved,
            },
        );
        let weak = Arc::downgrade(self);
        let expiry_handle = handle.clone();
        let expiry_generation = source_generation;
        burrata_core::rt::spawn(async move {
            tokio::time::sleep(PENDING_NATIVE_SOURCE_TTL).await;
            let Some(service) = weak.upgrade() else {
                return;
            };
            if let Ok(mut pending) = service.inner.pending_native_sources.lock() {
                if pending.get(&expiry_handle).is_some_and(|source| {
                    source.expires_at == expires_at && source.source_generation == expiry_generation
                }) {
                    pending.remove(&expiry_handle);
                }
            };
        });
        Ok(handle)
    }

    /// Changes with every start and stop, not with queue additions: for `unchangedSince`.
    pub fn generation(&self) -> u64 {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation
    }

    /// The queue's occurrence ids, the current position and the player status,
    /// read together from one locked state (party mode attributes queue
    /// additions by occurrence id).
    pub fn queue_position(&self) -> (Vec<String>, usize, String) {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.entries.clone(), state.index, state.status.clone())
    }

    /// Previous, queue undo and saved snapshots all reuse occurrence IDs.
    pub fn can_replay_entry(&self, entry: &str) -> bool {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.iter().any(|id| id == entry)
            || state
                .queue_undo
                .iter()
                .filter(|undo| undo.created_at.elapsed() < QUEUE_UNDO_TTL)
                .chain(
                    state
                        .queue_snapshots
                        .iter()
                        .map(|snapshot| &snapshot.record),
                )
                .any(|record| record.entries.iter().any(|id| id == entry))
    }

    /// Read a new playing session and its display row under one lock. Repeats
    /// start new sessions, while seeks and source recovery continue the old one.
    pub fn party_playing(&self, previous: Option<&str>) -> Option<(String, String, Track)> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.status != "playing"
            || !state.output_ready
            || previous == Some(state.session.as_str())
            || state.track().is_some_and(directory_radio::temporary)
        {
            return None;
        }
        Some((
            state.entries.get(state.index)?.clone(),
            state.session.clone(),
            state.display_track(state.track()?).into_owned(),
        ))
    }

    /// Occurrences and track identities for validating a party checkpoint.
    pub fn party_queue_identity(&self) -> Vec<(String, String)> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .iter()
            .zip(&state.queue)
            .filter(|(_, t)| !directory_radio::temporary(t))
            .map(|(entry, t)| (entry.clone(), t.id.clone()))
            .collect()
    }

    /// Whether the queue holds a track with this id (any occurrence).
    pub fn queue_contains_track(&self, track_id: &str) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue
            .iter()
            .any(|track| track.id == track_id && !directory_radio::temporary(track))
    }

    /// The queue entry ids that hold a track with this id.
    pub fn queue_entries_of(&self, track_id: &str) -> Vec<String> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .queue
            .iter()
            .zip(state.entries.iter())
            .filter(|(track, _)| track.id == track_id && !directory_radio::temporary(track))
            .map(|(_, entry)| entry.clone())
            .collect()
    }

    /// Snapshot the paused party at one occurrence, including all upcoming
    /// rows. Public playback pages are capped and cannot serve as a handoff.
    pub fn paused_party_queue(&self, entry: &str) -> Option<(f64, Vec<(String, Track)>)> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.status != "paused"
            || state.entries.get(state.index)?.as_str() != entry
            || state.track().is_some_and(directory_radio::temporary)
        {
            return None;
        }
        Some((
            state.position,
            state
                .entries
                .iter()
                .zip(&state.queue)
                .skip(state.index)
                .filter(|(_, row)| !directory_radio::temporary(row))
                .map(|(id, row)| (id.clone(), state.display_track(row).into_owned()))
                .collect(),
        ))
    }

    pub fn snapshot_page(&self, offset: usize, limit: usize) -> Value {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut value = state.snapshot_page(self.native_enabled(), offset, limit);
        hydrate_view_snapshot(&state, &self.inner.store, &mut value);
        self.refresh_position(&state, &mut value);
        value
    }
    pub fn subscribe(&self) -> watch::Receiver<Value> {
        self.inner.updates.subscribe()
    }

    fn publish(&self) {
        let (full, lite, queue_revision, include_queue) = {
            let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            // Keep optional provider jobs out of the whole playback session,
            // including muted output and source recovery. Observe while holding
            // the state lock so concurrent publications cannot reopen the gate
            // using an older paused snapshot.
            burrata_providers::source_preparation::observe_playback_status(&s.status);
            self.observe_album_queue(&s);
            let include_queue = s.published_queue_revision != Some(s.queue_revision);
            let revision = s.queue_revision;
            let mut lite = s.snapshot(self.native_enabled(), false);
            if let Some(origin) = &s.failure_skip_origin {
                lite["failureSkipOrigin"] = json!(origin);
            }
            let mut full = s.snapshot(self.native_enabled(), include_queue);
            hydrate_view_snapshot(&s, &self.inner.store, &mut full);
            self.refresh_position(&s, &mut full);
            if let Some(stamp) = full.get("positionSampledAtMs") {
                lite["positionSampledAtMs"] = stamp.clone();
                lite["position"] = full["position"].clone();
                lite["chapter"] = full["chapter"].clone();
            }
            (full, lite, revision, include_queue)
        };
        if self.native_enabled() && burrata_providers::playback_diagnostics::is_enabled() {
            burrata_providers::playback_diagnostics::record_native_snapshot(
                &full,
                burrata_providers::playback_diagnostics::NativeDiagnosticMoment::Snapshot,
            );
        }
        self.inner.updates.send_replace(lite);
        if self.native_enabled() {
            if self
                .inner
                .events
                .try_emit_json("native-playback-state", full)
                .is_ok()
                && include_queue
            {
                let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if s.queue_revision == queue_revision {
                    s.published_queue_revision = Some(queue_revision);
                }
            }
            self.persist();
        }
    }
    fn change(&self, f: impl FnOnce(&mut State)) {
        let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut s);
        s.revision += 1;
        drop(s);
        self.publish();
    }
    /// Keep a prepared next song from starting while this one fades.
    fn withdraw_successor(&self) {
        let (active, withdrawn) = {
            let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(preload) = s.preload.as_ref().filter(|p| p.handoff.withdraw()) else {
                return;
            };
            let withdrawn = preload.generation;
            cancel_preload_state(&mut s);
            (s.generation, withdrawn)
        };
        self.clear_output_preload(active, Some(withdrawn));
    }
    fn pause_now(&self) -> Result<(), String> {
        let crossfade_owned = {
            let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            s.crossfade_transition.is_some()
                || s.preload
                    .as_ref()
                    .is_some_and(|p| p.crossfade_seconds.is_some())
        };
        if !crossfade_owned {
            self.clear_preload();
        }
        let resolving = {
            let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            ["resolving", "buffering"].contains(&s.status.as_str())
        };
        if resolving {
            self.cancel();
        } else {
            self.inner.output.send(OutputCommand::Pause)?;
            self.inner.audible.send_replace(false);
        }
        self.change(|s| {
            s.seek_watchdog_epoch = s.seek_watchdog_epoch.wrapping_add(1);
            s.recovered_audio_since = None;
            s.healthy_output_since = None;
            s.status = "paused".into();
            s.message = "Paused".into();
            s.play_intent = None;
        });
        Ok(())
    }
    fn cancel(&self) {
        let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        self.cancel_locked(&mut s);
    }
    fn cancel_locked(&self, s: &mut State) {
        s.buffered_audio = None;
        if let Some(tx) = s.cancel.take() {
            let _ = tx.send(true);
        }
        s.generation_counter += 1;
        s.generation = s.generation_counter;
        self.inner
            .output
            .tap()
            .radio_delay
            .configure(s.generation, 0, false);
        s.output_ready = false;
        s.crossfade_transition = None;
        s.opus_decoder_capability = None;
        s.pending_seek_generation = None;
        s.steady_http_stream = false;
        s.seek_watchdog_epoch = s.seek_watchdog_epoch.wrapping_add(1);
        cancel_preload_state(s);
        self.inner.audible.send_replace(false);
        let _ = self.inner.output.send(OutputCommand::Stop);
    }
    // Caller holds the command lock, so a newer pause, seek or queue change
    // cannot interleave between checking ownership and starting the next item.
    fn expire_generation_checked(&self, generation: u64, expected_seek_epoch: Option<u64>) -> bool {
        let (message, diagnostic) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let message =
                deadline_failure_for_active_operation(&state, generation, expected_seek_epoch);
            if expected_seek_epoch.is_none() && message.is_some() {
                record_startup_transition(&state, "startup_watchdog_expired");
            }
            let diagnostic = message
                .is_some()
                .then(|| state.native_decoder_diagnostic.take())
                .flatten();
            (message, diagnostic)
        };
        if let Some(context) = diagnostic.as_ref() {
            record_native_decoder_diagnostic(
                context,
                "decoder_end",
                Some("deadline"),
                Some("timeout"),
            );
        }
        if let Some(message) = message {
            self.recover_failure(generation, message, RecoveryTrigger::SourceResolution);
        }
        message.is_some()
    }
    fn watch_ready_seek(&self, generation: u64, epoch: u64, deadline: Instant) {
        let service = self.clone();
        let updates = self.subscribe();
        burrata_core::rt::spawn(async move {
            let state_service = service.clone();
            if wait_for_ready_seek_audio(updates, generation, epoch, deadline, move || {
                let state = state_service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                (
                    state.generation,
                    state.status.clone(),
                    state.seek_watchdog_epoch,
                )
            })
            .await
            {
                let _command = service.inner.commands.lock().await;
                service.expire_generation_checked(generation, Some(epoch));
            }
        });
    }
    fn current(&self, g: u64) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
            == g
    }
    /// Keep the guest session so native playback can check its current permissions.
    fn note_guest_songs(&self, tracks: &[Track]) -> Result<(), String> {
        if burrata_store::storage::is_guest_call() {
            self.inner
                .store
                .remember_guest_songs(tracks.iter().map(|track| track.id.as_str()))?;
        }
        Ok(())
    }

    pub async fn execute(&self, command: Value) -> Result<Value, String> {
        self.execute_checked(command, None, None, None, None).await
    }
    pub fn queued_playback_epoch(&self) -> u64 {
        self.inner.state.lock().unwrap().queued_intent_epoch
    }
    pub async fn execute_guarded_committed(
        &self,
        command: Value,
        expected_epoch: u64,
        permit: impl FnOnce() -> bool + Send + 'static,
        commit: impl FnOnce(Value) -> Result<(), String> + Send + 'static,
    ) -> Result<Value, String> {
        self.execute_checked(
            command,
            Some(Box::new(permit)),
            Some(expected_epoch),
            Some(Box::new(commit)),
            None,
        )
        .await
    }
    async fn execute_checked(
        &self,
        command: Value,
        permit: Option<Box<dyn FnOnce() -> bool + Send>>,
        expected_epoch: Option<u64>,
        commit: Option<QueuedPlaybackCommit>,
        directory_owner: Option<String>,
    ) -> Result<Value, String> {
        if command.get("queueManifestRefs").is_some() {
            return Err("Playback manifest references are internal".into());
        }
        let operation_received_at = Instant::now();
        let operation_received_wall_ms = system_time_ms();
        let mut command_guard = self.inner.commands.lock().await;
        let playback_settings = self.inner.store.playback_settings()?;
        // Read by the output worker when it next opens the device.
        crate::output_buffer::set_mode(playback_settings.output_buffer);
        let budget = playback_settings.playback_startup_timeout();
        self.inner.state.lock().unwrap().startup_budget = budget;
        if let Some(expected) = expected_epoch {
            let current = self.inner.state.lock().unwrap().queued_intent_epoch;
            if !crate::queued_playback::native_start_is_current(
                expected,
                current,
                permit.is_some_and(|permit| permit()),
            ) {
                return Err("Queued playback operation was cancelled or superseded".into());
            }
        }
        if !self.native_enabled() {
            return Err("Native playback is not enabled".into());
        }
        if self.inner.migration_pending.load(Ordering::Acquire) {
            return Err("Native playback session migration is pending".into());
        }
        // Resolve the ID under the command lock, before changing playback.
        // A failed or stale lookup leaves the current selection alone.
        let directory_station = directory_owner
            .map(|owner| {
                self.inner
                    .directory_radio
                    .lock()
                    .map_err(|_| "Directory playback unavailable")?
                    .station(&owner, &command, Instant::now())
            })
            .transpose()?;
        let command = if let Some(station) = &directory_station {
            json!({"action":"play","tracks":[directory_radio::display_track(station)],"index":0})
        } else {
            command
        };
        let action = command["action"]
            .as_str()
            .ok_or("Playback action is missing")?;
        if command.get("queueManifestId").is_some() && action != "play" {
            return Err("Playback manifests require a library play request".into());
        }
        // A moderator may have selected an occurrence before another command
        // changed the queue. Never remove or skip its replacement.
        if let Some(entry) = command.get("expectedEntryId").and_then(Value::as_str) {
            let state = self.inner.state.lock().unwrap();
            let index = match action {
                "next" | "resume" | "pause" => Some(state.index),
                "remove_many" => command["indices"][0].as_u64().map(|i| i as usize),
                _ => None,
            };
            if let Some(index) = index {
                if state.entries.get(index).map(String::as_str) != Some(entry) {
                    return Err("Queue item changed before moderation".into());
                }
            }
        }
        // A start nobody pressed is for the silence it was decided on: a stop, a pause or another
        // start in between wins.
        if let Some(expected) = command.get("expectedStatus").and_then(Value::as_str) {
            let state = self.inner.state.lock().unwrap();
            // The generation also tells a stop of something already silent.
            if state.status != expected
                || command["unchangedSince"].as_u64() != Some(state.generation)
            {
                return Err("Playback changed before this command".into());
            }
        }
        // Compare while holding commands lock, so a stale cancel cannot stop a
        // newer command between its ownership check and stop mutation.
        if let Some(expected) = command
            .get("expectedQueuedOperationId")
            .and_then(Value::as_str)
        {
            if action != "stop" {
                return Err("Expected queued owner is supported only for stop".into());
            }
            let owned = crate::queued_playback::native_stop_is_owned(
                expected,
                self.inner
                    .state
                    .lock()
                    .unwrap()
                    .queued_operation_id
                    .as_deref(),
            );
            if !owned {
                return Ok(self.snapshot_without_queue());
            }
        }
        if let Some(expected) = command.get("expectedHandoffId").and_then(Value::as_str) {
            if action != "stop" {
                return Err("Expected handoff owner is supported only for stop".into());
            }
            if !handoff_stop_is_owned(
                expected,
                self.inner.state.lock().unwrap().handoff_id.as_deref(),
            ) {
                return Ok(self.snapshot_without_queue());
            }
        }
        // A service that acts on a snapshot (Android without audio focus) pauses
        // the playback it saw, never one started since. Every start needs the
        // commands lock held here.
        if let Some(expected) = command
            .get("expectedGeneration")
            .filter(|value| !value.is_null())
        {
            if action != "pause" {
                return Err("Expected generation is supported only for pause".into());
            }
            let expected = expected.as_u64().ok_or("Invalid expected generation")?;
            let current = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .generation;
            if current != expected {
                return Ok(self.snapshot_without_queue());
            }
        }
        let fade = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let (status, generation) = (state.status.clone(), state.generation);
            let wanted = command["fade"].as_bool() == Some(true);
            crate::pause_fade::step(&mut state.fading, action, wanted, &status, generation)
        };
        match fade {
            crate::pause_fade::Step::Pass => {}
            crate::pause_fade::Step::Start => {
                let generation = self.inner.state.lock().unwrap().generation;
                self.inner.output.send(OutputCommand::FadePause {
                    generation,
                    milliseconds: u32::from(playback_settings.fade_pause_seconds) * 1000,
                })?;
                self.withdraw_successor();
                self.change(|_| {});
                return Ok(self.snapshot_without_queue());
            }
            crate::pause_fade::Step::CallOff => {
                self.inner.output.send(OutputCommand::CancelFade)?;
                self.change(|_| {});
                if matches!(action, "resume" | "seek") {
                    self.prepare_next();
                }
            }
        }
        if action == "seek" {
            let expected_entry = command
                .get("expectedEntryId")
                .map(|value| value.as_str().ok_or("Invalid expected queue entry ID"))
                .transpose()?;
            let entry_is_current = {
                let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                seek_entry_is_current(&state, expected_entry)
            };
            if !entry_is_current {
                return Ok(self.snapshot_without_queue());
            }
        }
        // Playback control lets others move through the queue, never into the owner's temporary
        // station; a party (`skipTemporary`) does not touch it at all.
        let party = command["skipTemporary"] == true;
        let non_owner = burrata_store::storage::is_non_owner_call();
        if party || non_owner {
            let state = self.inner.state.lock().unwrap();
            if non_owner && state.starts_temporary(action, &command)
                || party && state.touches_temporary(action, &command)
            {
                return Err(OWNER_STATION.into());
            }
        }
        // A stopped tune is good for half a day. Playback that never stopped goes on, and so does
        // its own recovery.
        if matches!(action, "resume" | "seek" | "select" | "next" | "previous")
            && self
                .inner
                .state
                .lock()
                .unwrap()
                .tune_expired(action, &command)
        {
            return Err(directory_radio::SEARCH_AGAIN.into());
        }
        if action == "pause_after" {
            let (active, withdrawn, rearm) = {
                let mut state = self.inner.state.lock().unwrap();
                let was_current = state.pause_after_current();
                let withdrawn = state.set_pause_after(&command)?;
                state.revision += 1;
                (
                    state.generation,
                    withdrawn,
                    was_current && !state.pause_after_current(),
                )
            };
            if withdrawn.is_some() {
                self.clear_output_preload(active, withdrawn);
            }
            self.publish();
            if rearm {
                self.prepare_next();
            }
            return Ok(self.snapshot_without_queue());
        }
        self.inner.state.lock().unwrap().handoff_id = None;
        let queued_operation_id = parse_operation_id(command.get("queuedOperationId"))?;
        let client_operation_id = parse_operation_id(command.get("operationId"))?;
        let client_started_at_ms = parse_client_started_at_ms(command.get("clientStartedAtMs"))?;
        let operation_id = ensure_command_operation_id(client_operation_id, action);
        let command_bytes = (operation_id.is_some() || client_started_at_ms.is_some())
            .then(|| command.to_string().len());
        let click_to_ipc_ms = client_started_at_ms
            .and_then(|started| operation_received_wall_ms.checked_sub(started));
        let selection_fade = playback_settings.soft_track_selection_enabled
            && command["trackSelection"].as_bool() == Some(true)
            && queued_operation_id.is_none()
            && commit.is_none();
        if matches!(
            action,
            "queue"
                | "remove"
                | "remove_many"
                | "reorder"
                | "sort_upcoming"
                | "shuffle"
                | "repeat"
                | "pause"
                | "seek"
        ) {
            self.clear_preload();
        }
        let mut queued_entries = None;
        match action {
            "play" => {
                let manifest_id = command
                    .get("queueManifestId")
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or("Invalid playback manifest")
                    })
                    .transpose()?;
                let manifest_lease = manifest_id
                    .as_deref()
                    .map(|id| self.inner.store.lease_playback_view_manifest(id))
                    .transpose()?;
                let tracks: Vec<Track> = if let Some(manifest) = &manifest_id {
                    let entries = self.inner.store.playback_view_manifest(manifest)?;
                    let sources_bytes = command
                        .get("queueSources")
                        .map_or(0, |value| value.to_string().len());
                    let record_bytes = entries
                        .iter()
                        .map(|entry| entry.listing_id.len() + 320)
                        .sum::<usize>()
                        .saturating_add(sources_bytes.saturating_mul(2));
                    if record_bytes > MAX_VIEW_RECORD_BYTES
                        || view_live_bytes(
                            entries.iter().map(|entry| entry.listing_id.len()),
                            sources_bytes,
                        )
                        .is_none_or(|bytes| bytes > MAX_VIEW_LIVE_BYTES)
                    {
                        return Err("This library queue exceeds the playback memory budget. Narrow the list before starting playback.".into());
                    }
                    entries
                        .into_iter()
                        .map(|entry| view_track_identity(entry.listing_id))
                        .collect()
                } else {
                    let tracks: Vec<Track> = serde_json::from_value(command["tracks"].clone())
                        .map_err(|_| "Invalid playback tracks")?;
                    if directory_station.is_none() {
                        Self::validate_queue_structure(&tracks)?;
                        self.refuse_unmarked_stations(&tracks)?;
                    }
                    tracks
                };
                if tracks.is_empty() {
                    return Err("The playback view is empty".into());
                }
                self.note_guest_songs(&tracks)?;
                let mut tracks = tracks;
                let album_context = command
                    .get("loudnessAlbumResource")
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        serde_json::from_value::<crate::loudness::LoudnessResourceIdentity>(
                            value.clone(),
                        )
                        .map_err(|_| "Invalid album loudness queue identity")
                    })
                    .transpose()?;
                if let Some(resource) = album_context.as_ref() {
                    validate_loudness_album_queue_binding(resource, &tracks)?;
                }
                let index = command["index"].as_u64().unwrap_or(0) as usize;
                if index >= tracks.len() {
                    return Err("Queue position is out of range".into());
                }
                if let Some(manifest) = &manifest_id {
                    tracks[index] = self
                        .inner
                        .store
                        .playback_view_tracks(manifest, &[tracks[index].id.clone()])?
                        .into_iter()
                        .next()
                        .ok_or("Playback manifest lost its selected occurrence")?;
                }
                let candidate = command
                    .get("candidate")
                    .filter(|v| !v.is_null())
                    .map(|v| {
                        serde_json::from_value::<Candidate>(v.clone())
                            .map_err(|_| "Invalid audio candidate")
                    })
                    .transpose()?;
                let sources = queue_sources_arg(command.get("queueSources"), tracks.len());
                let candidate_only = command["candidateOnly"].as_bool().unwrap_or(false);
                if candidate_only && candidate.is_none() {
                    return Err("Source audition requires a selected audio candidate".into());
                }
                let position = playback_position_value(command.get("position"), 0.)?;
                {
                    let state = self.inner.state.lock().unwrap();
                    let kept = upcoming_user_queued(&state);
                    if replaced_queue_dropped(&state, &tracks, &kept) >= QUEUE_UNDO_MIN_DROPPED {
                        check_view_record_budget(&state)?;
                    }
                }
                let mut selection = Some(PlaybackSelection {
                    manifest_shuffle: manifest_id.is_some()
                        && command["queueManifestShuffle"] == true,
                    manifest_id,
                    manifest_lease,
                    tracks,
                    candidate,
                    album_context,
                    context_name: queue_context_name(command.get("contextName")),
                    sources,
                });
                if selection_fade
                    && !candidate_only
                    && position == 0.0
                    && self.request_soft_transition(
                        index,
                        playback_settings.crossfade_seconds,
                        &mut selection,
                        ManualFadeKind::TrackSelection,
                    )
                {
                    self.change(|s| {
                        begin_operation(
                            s,
                            operation_id.as_deref(),
                            "transition",
                            operation_received_at,
                            client_started_at_ms,
                            click_to_ipc_ms,
                            command_bytes,
                        );
                        s.queued_operation_id = None;
                        finish_external_queued_owner(s, "play");
                    });
                    return Ok(self.snapshot_without_queue());
                }
                self.cancel();
                let mut candidate = None;
                self.change(|s| {
                    begin_operation(
                        s,
                        operation_id.as_deref(),
                        "startup",
                        operation_received_at,
                        client_started_at_ms,
                        click_to_ipc_ms,
                        command_bytes,
                    );
                    s.queued_intent_epoch = s.queued_intent_epoch.wrapping_add(1);
                    s.queued_operation_id = queued_operation_id.clone();
                    candidate = selection
                        .take()
                        .unwrap()
                        .activate(s, index, None, candidate_only);
                    if let Some(station) = directory_station {
                        let expires = Instant::now() + directory_radio::TUNE_LIFE;
                        s.directory_tune = Some((s.entries[s.index].clone(), station, expires));
                        s.play_intent = Some(s.entries[s.index].clone());
                    }
                    s.position = position;
                });
                self.start_with_pause_and_resolved_source(
                    candidate,
                    position,
                    false,
                    false,
                    None,
                    Some(operation_received_at + budget),
                );
            }
            "queue" => {
                let tracks: Vec<Track> = serde_json::from_value(command["tracks"].clone())
                    .map_err(|_| "Invalid queue tracks")?;
                Self::validate_queue_structure(&tracks)?;
                self.refuse_unmarked_stations(&tracks)?;
                let album_context = command
                    .get("loudnessAlbumResource")
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        serde_json::from_value::<crate::loudness::LoudnessResourceIdentity>(
                            value.clone(),
                        )
                        .map_err(|_| "Invalid album loudness queue identity")
                    })
                    .transpose()?;
                if let Some(resource) = album_context.as_ref() {
                    validate_loudness_album_queue_binding(resource, &tracks)?;
                }
                let track_count = tracks.len();
                let sources = queue_sources_arg(command.get("queueSources"), track_count);
                let mode = command["mode"].as_str().unwrap_or("append");
                if !["append", "replace", "next"].contains(&mode) {
                    return Err("Unknown queue mode".into());
                }
                self.note_guest_songs(&tracks)?;
                let user_queued = match command.get("origin").and_then(Value::as_str) {
                    None | Some("context") => false,
                    Some("userQueued") => mode != "replace",
                    Some(_) => return Err("Unknown queue origin".into()),
                };
                if mode != "replace" && {
                    let state = self.inner.state.lock().unwrap();
                    state.queue.len().saturating_sub(state.view_manifests.len()) + tracks.len()
                        > 10000
                } {
                    return Err("Queue is limited to 10000 tracks".into());
                }
                let preserve = command["preserveCurrent"].as_bool().unwrap_or(false) && {
                    let s = self.inner.state.lock().unwrap();
                    s.track()
                        .is_some_and(|t| tracks.first().is_some_and(|next| next.id == t.id))
                };
                if mode == "replace" && !preserve {
                    self.cancel();
                }
                self.change(|s| {
                    if mode == "replace" {
                        clear_playback_failures(s);
                        if !preserve {
                            s.status = "idle".into();
                            s.position = 0.;
                            s.duration = 0.;
                            s.station = None;
                            clear_radio_display(s);
                            s.radio_history.clear();
                            s.candidate = None;
                            s.quality = json!({});
                            s.session.clear();
                            s.recorded = false;
                            s.offset = 0.;
                            s.end = None;
                            s.message = "Queue ready".into();
                        }
                    }
                    let at = if mode == "replace" {
                        s.loudness_queue_contexts.clear();
                        replace_queued_tracks(s, tracks, preserve);
                        s.queue_sources.clear();
                        bind_queue_sources(s, 0, &sources);
                        s.user_queued_entries.clear();
                        s.queue_context_name = queue_context_name(command.get("contextName"));
                        s.queue_undo = None;
                        s.queue_addition_undo = None;
                        0
                    } else {
                        let at = insert_queue_tracks(s, tracks, mode, user_queued);
                        bind_queue_sources(s, at, &sources);
                        if user_queued && track_count > 1 {
                            s.queue_undo = None;
                            s.queue_addition_undo = Some(QueueAdditionUndo {
                                token: uuid::Uuid::new_v4().to_string(),
                                created_at: Instant::now(),
                                entries: s.entries[at..at + track_count].iter().cloned().collect(),
                            });
                        }
                        at
                    };
                    // Capture the exact occurrences in request order while the
                    // mutation still owns the state, independent of paging.
                    queued_entries = Some(s.entries[at..at + track_count].to_vec());
                    bind_loudness_context_to_queue_range(
                        s,
                        at,
                        track_count,
                        album_context.as_ref(),
                    );
                    mark_queue_changed(s);
                });
            }
            "select" => {
                let index = command["index"].as_u64().ok_or("Queue position missing")? as usize;
                let expected_revision = command
                    .get("expectedQueueRevision")
                    .map(|value| value.as_u64().ok_or("Invalid expected queue revision"))
                    .transpose()?;
                let expected_entry_id = command
                    .get("expectedEntryId")
                    .map(|value| value.as_str().ok_or("Invalid expected queue entry ID"))
                    .transpose()?;
                if expected_revision.is_some() != expected_entry_id.is_some() {
                    return Err("Queue selection requires both revision and entry ID".into());
                }
                let retry_other_youtube_source = command["retryOtherYoutubeSource"]
                    .as_bool()
                    .unwrap_or(false);
                if retry_other_youtube_source && expected_entry_id.is_none() {
                    return Err("YouTube retry requires a queue occurrence identity".into());
                }
                let album_context = command
                    .get("loudnessAlbumResource")
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        serde_json::from_value::<crate::loudness::LoudnessResourceIdentity>(
                            value.clone(),
                        )
                        .map_err(|_| "Invalid album loudness queue identity")
                    })
                    .transpose()?;
                {
                    let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    select_queue_occurrence(
                        &mut s,
                        index,
                        expected_revision,
                        expected_entry_id,
                        |s| {
                            if let Some(resource) = album_context.as_ref() {
                                bind_loudness_context_to_matching_queue(s, resource)?;
                            }
                            if retry_other_youtube_source {
                                unpin_failed_youtube_occurrence(s, index)?;
                            }
                            begin_operation(
                                s,
                                operation_id.as_deref(),
                                "transition",
                                operation_received_at,
                                client_started_at_ms,
                                click_to_ipc_ms,
                                command_bytes,
                            );
                            s.failed_occurrence_ids.clear();
                            if index != s.index {
                                s.clear_current_marker();
                                if index > s.index
                                    && s.pause_after_entry_id.as_ref().is_some_and(|entry| {
                                        s.entries[s.index..index].contains(entry)
                                    })
                                {
                                    s.pause_after_entry_id = None;
                                }
                            }
                            Ok(())
                        },
                    )?;
                    s.revision += 1;
                }
                let soft = !retry_other_youtube_source
                    && selection_fade
                    && self.request_soft_transition(
                        index,
                        playback_settings.crossfade_seconds,
                        &mut None,
                        ManualFadeKind::TrackSelection,
                    );
                if !soft {
                    let mut state = self.inner.state.lock().unwrap();
                    hydrate_view_positions(&mut state, &self.inner.store, &[index])?;
                    self.cancel_locked(&mut state);
                    state.index = index;
                    // Granted here, once nothing can refuse the selection any more.
                    if !non_owner {
                        state.grant_current();
                    }
                    state.recovery = 0;
                    clear_current_source_failure(&mut state);
                    state.revision += 1;
                    drop(state);
                    self.publish();
                    self.start(None, 0., false);
                }
            }
            "pause" => self.pause_now()?,
            "resume" => {
                let (
                    status,
                    position,
                    candidate,
                    ready,
                    continuing,
                    pending_seek,
                    local_storage_failed,
                ) = {
                    let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let (position, ready, continuing) = s.resume_target();
                    (
                        s.status.clone(),
                        position,
                        s.candidate.clone(),
                        ready,
                        continuing && !s.session.is_empty(),
                        s.pending_seek_generation.filter(|g| *g == s.generation),
                        s.last_local_storage_failure.is_some(),
                    )
                };
                if status == "playing" {
                    return Ok(self.snapshot_without_queue());
                }
                if ready {
                    // Someone else resumes only what may be heard as it is.
                    if non_owner && !self.inner.state.lock().unwrap().may_open() {
                        return Ok(self.snapshot_without_queue());
                    }
                    self.inner.output.send(OutputCommand::Resume)?;
                    if !non_owner {
                        self.inner.state.lock().unwrap().grant_current();
                    }
                    let mut seek_watchdog = None;
                    self.change(|s| {
                        self.inner.audible.send_replace(s.volume > 0.);
                        arm_native_stall_resume(s, Instant::now(), true);
                        if pending_seek.is_some() {
                            arm_resumed_seek_metrics(s, Instant::now());
                            s.seek_watchdog_epoch = s.seek_watchdog_epoch.wrapping_add(1);
                            seek_watchdog =
                                pending_seek.map(|generation| (generation, s.seek_watchdog_epoch));
                            s.status = "buffering".into();
                            s.message = "Buffering audio…".into();
                        } else {
                            s.status = "playing".into();
                            s.message = "Playing audio".into();
                        }
                    });
                    if let Some((generation, epoch)) = seek_watchdog {
                        self.watch_ready_seek(
                            generation,
                            epoch,
                            Instant::now() + self.inner.state.lock().unwrap().startup_budget,
                        );
                    }
                    self.record_started();
                } else {
                    let failed_resume = status == "failed";
                    if failed_resume && !local_storage_failed {
                        self.invalidate_candidate_preview_audio(candidate.as_ref());
                    }
                    if !non_owner {
                        self.inner.state.lock().unwrap().grant_current();
                    }
                    self.change(|s| {
                        // A restored queue may have no foreground operation yet.
                        if failed_resume || s.operation_id.is_none() {
                            begin_operation(
                                s,
                                operation_id.as_deref(),
                                "startup",
                                operation_received_at,
                                client_started_at_ms,
                                click_to_ipc_ms,
                                command_bytes,
                            );
                        }
                        if failed_resume {
                            reset_failed_resume_diagnostics(s);
                        } else if !continuing {
                            s.recovery = 0;
                            s.recovery_deadline = None;
                            s.recovered_audio_since = None;
                        }
                        if continuing {
                            arm_paused_startup_resume(s, Instant::now());
                            arm_native_stall_resume(s, Instant::now(), false);
                        }
                        if pending_seek.is_some() {
                            arm_resumed_seek_metrics(s, Instant::now());
                        }
                    });
                    self.start(candidate, position, continuing);
                }
            }
            "stop" => {
                self.cancel();
                self.change(|s| {
                    s.pause_after_entry_id = None;
                    s.status = "idle".into();
                    s.natural_queue_end = false;
                    s.position = 0.;
                    s.message = "Stopped".into();
                    s.play_intent = None;
                });
            }
            "seek" => {
                let position = playback_position_value(command.get("position"), 0.)?;
                let (
                    duration,
                    explicit_range,
                    offset,
                    station,
                    ready,
                    status,
                    candidate,
                    pause_when_ready,
                ) = {
                    let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        s.duration,
                        s.track()
                            .is_some_and(|track| track.playback_range.is_some()),
                        s.offset,
                        s.station.is_some(),
                        s.output_ready,
                        s.status.clone(),
                        s.candidate.clone(),
                        s.pause_when_ready,
                    )
                };
                if station {
                    return Err("Live radio cannot seek".into());
                }
                // Whole-recording duration can still be an estimate. Let the decoder
                // seek beyond it; only an explicit chapter is a hard boundary.
                if explicit_range && duration > 0. && position > duration {
                    return Err("Position exceeds track duration".into());
                }
                if seek_clearly_past_end(duration, position) {
                    return Err(format!(
                        "Cannot seek to {position:.0} s: the track is only {duration:.0} s long"
                    ));
                }
                let mut seek_watchdog = None;
                let deferred_seek = deferred_seek_status(&status, ready)
                    && self.inner.state.lock().unwrap().track().is_some();
                if ready && !deferred_seek {
                    let mut s = self.inner.state.lock().unwrap();
                    record_seek_context(
                        &mut s,
                        operation_id.clone(),
                        operation_received_at,
                        client_started_at_ms,
                        click_to_ipc_ms,
                        command_bytes,
                    );
                    s.generation_counter += 1;
                    s.generation = s.generation_counter;
                    s.crossfade_transition = None;
                    s.seek_watchdog_epoch = s.seek_watchdog_epoch.wrapping_add(1);
                    s.pending_seek_generation = Some(s.generation);
                    s.seek_requested = (status != "paused").then(Instant::now);
                    s.seek_first_audio_ms = None;
                    s.seek_operation_first_audio_ms = None;
                    s.recovered_audio_since = None;
                    s.healthy_output_since = None;
                    self.inner.output.send(OutputCommand::Seek {
                        generation: s.generation,
                        position: position + offset,
                    })?;
                    seek_watchdog = (status != "paused")
                        .then_some(operation_received_at + s.startup_budget)
                        .map(|deadline| (s.generation, s.seek_watchdog_epoch, deadline));
                    if seek_watchdog.is_some() {
                        s.status = "buffering".into();
                        s.message = "Buffering audio…".into();
                    }
                } else if matches!(status.as_str(), "resolving" | "buffering" | "playing") {
                    self.change(|s| {
                        record_seek_context(
                            s,
                            operation_id.clone(),
                            operation_received_at,
                            client_started_at_ms,
                            click_to_ipc_ms,
                            command_bytes,
                        );
                        s.seek_requested = (status != "paused").then(Instant::now);
                        s.seek_first_audio_ms = None;
                        s.seek_operation_first_audio_ms = None;
                        s.recovered_audio_since = None;
                        s.healthy_output_since = None;
                    });
                    if !non_owner {
                        self.inner.state.lock().unwrap().grant_current();
                    }
                    self.start_with_pause(candidate, position, true, pause_when_ready);
                } else if deferred_seek {
                    // Retained stopped/ended output must not restart from a seek. Invalidate old callbacks now,
                    // retain this request while paused, and resolve only on Resume.
                    self.cancel();
                    self.change(|s| {
                        record_seek_context(
                            s,
                            operation_id.clone(),
                            operation_received_at,
                            client_started_at_ms,
                            click_to_ipc_ms,
                            command_bytes,
                        );
                        s.recovered_audio_since = None;
                        s.healthy_output_since = None;
                        defer_paused_seek(s);
                    });
                }
                self.change(|s| {
                    s.position = position;
                    s.seek_serial += 1;
                });
                if let Some((generation, epoch, deadline)) = seek_watchdog {
                    self.watch_ready_seek(generation, epoch, deadline);
                }
            }
            "volume" => {
                let volume = positive(command.get("volume"), 0.8)?;
                if volume > 1. {
                    return Err("Volume must be from zero to one".into());
                }
                self.inner
                    .output
                    .send(OutputCommand::Volume(volume as f32))?;
                self.change(|s| {
                    s.volume = volume;
                    // A changed value only: the radio worker takes a change for a gap in the sound.
                    let heard = s.status == "playing" && volume > 0.;
                    self.inner
                        .audible
                        .send_if_modified(|audible| std::mem::replace(audible, heard) != heard);
                });
            }
            "repeat" => {
                let mode = command["mode"].as_str().ok_or("Repeat mode missing")?;
                if !["off", "one", "all"].contains(&mode) {
                    return Err("Invalid repeat mode".into());
                }
                self.change(|s| s.repeat = mode.into());
            }
            "shuffle" => {
                let enabled = command["enabled"]
                    .as_bool()
                    .ok_or("Shuffle setting missing")?;
                self.change(|s| set_queue_shuffle(s, enabled));
            }
            "sort_upcoming" => {
                let field = command["field"].as_str().ok_or("Sort field is missing")?;
                let direction = command["direction"].as_str().unwrap_or("asc");
                if !["asc", "desc"].contains(&direction) {
                    return Err("Sort direction must be asc or desc".into());
                }
                if ![
                    "title",
                    "artist",
                    "album",
                    "duration",
                    "releaseDate",
                    "dateAdded",
                    "sourceOrder",
                    "bpm",
                    "key",
                    "plays",
                    "views",
                ]
                .contains(&field)
                {
                    return Err("Unsupported playback sort field".into());
                }
                let collator = burrata_store::track_sort_text::collator()?;
                let descending = direction == "desc";
                let snapshot = {
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let snapshot = if state.view_manifests.is_empty() {
                        sort_upcoming(&mut state, field, descending, collator);
                        None
                    } else {
                        ViewSortKeys::capture(&state, field)
                    };
                    if snapshot.is_none() {
                        state.revision += 1;
                    }
                    snapshot
                };
                if let Some((scope, keys)) = snapshot {
                    // Ordinary sorts may yield to playback commands while
                    // reading the catalog. Guarded commits retain ownership.
                    let held_command = if expected_epoch.is_some() || commit.is_some() {
                        Some(command_guard)
                    } else {
                        drop(command_guard);
                        None
                    };
                    let store = self.inner.store.clone();
                    let field = field.to_owned();
                    let destinations = tokio::task::spawn_blocking(move || {
                        keys.sort(&store, &field, descending, collator)
                    })
                    .await
                    .map_err(|_| "Playback queue sort failed".to_owned())??;
                    command_guard = match held_command {
                        Some(guard) => guard,
                        None => self.inner.commands.lock().await,
                    };
                    if !self.native_enabled() {
                        return Err("Native playback is not enabled".into());
                    }
                    if self.inner.migration_pending.load(Ordering::Acquire) {
                        return Err("Native playback session migration is pending".into());
                    }
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    scope.apply(&mut state, destinations)?;
                    state.revision += 1;
                }
                self.publish();
            }
            "next" | "previous" => {
                self.change(|s| {
                    s.clear_current_marker();
                    begin_operation(
                        s,
                        operation_id.as_deref(),
                        "transition",
                        operation_received_at,
                        client_started_at_ms,
                        click_to_ipc_ms,
                        command_bytes,
                    )
                });
                if action == "previous" {
                    self.advance(-1, false);
                } else if !playback_settings.soft_next_enabled
                    || !self.request_soft_next(playback_settings.crossfade_seconds)
                {
                    self.advance(1, false);
                }
            }
            "remove" => {
                let at = command["index"].as_u64().ok_or("Queue position missing")? as usize;
                // One lock: playback may advance by itself between two, and the row that
                // takes over must be the one that was allowed.
                let current = {
                    let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if at >= s.queue.len() {
                        return Err("Queue position is out of range".into());
                    }
                    if non_owner && s.starts_temporary(action, &command) {
                        return Err(OWNER_STATION.into());
                    }
                    let current = at == s.index;
                    // The selection is the row that stays, or the one that takes over.
                    let kept = if current {
                        s.selection_after(action, &command)
                    } else {
                        Some(s.index)
                    };
                    if current {
                        self.cancel_locked(&mut s);
                        s.status = "idle".into();
                        // The row that takes over has not been reconnected yet.
                        s.recovery = 0;
                    }
                    s.queue.remove(at);
                    s.entries.remove(at);
                    mark_queue_changed(&mut s);
                    s.index = kept.map_or(0, |kept| kept - usize::from(at < kept));
                    s.revision += 1;
                    current
                };
                self.publish();
                if current && !self.inner.state.lock().unwrap().queue.is_empty() {
                    self.start(None, 0., false);
                }
            }
            "remove_many" => {
                let indices: Vec<usize> = serde_json::from_value(command["indices"].clone())
                    .map_err(|_| "Queue positions missing or invalid")?;
                let expected = command.get("expectedQueueRevision").and_then(Value::as_u64);
                {
                    let mut s = self.inner.state.lock().unwrap();
                    let entry = command.get("expectedEntryId").and_then(Value::as_str);
                    // Check under the mutation lock, including advancement past the requested song.
                    if command["pendingOnly"] == true {
                        let [at] = indices.as_slice() else {
                            return Err("Queue item changed before moderation".into());
                        };
                        if *at < s.index
                            || (*at == s.index && s.status != "idle")
                            || entry.is_none()
                            || s.entries.get(*at).map(String::as_str) != entry
                        {
                            return Err("Queue item changed before moderation".into());
                        }
                    }
                    if s.status == "idle" && indices.as_slice() == [s.index] && entry.is_some() {
                        if s.entries.get(s.index).map(String::as_str) != entry
                            || expected.is_some_and(|revision| revision != s.queue_revision)
                        {
                            return Err("Queue item changed before moderation".into());
                        }
                        remove_idle_occurrences(&mut s, &indices)?;
                    } else {
                        remove_queue_occurrences(&mut s, &indices, expected)?;
                    }
                    s.revision += 1;
                }
                self.publish();
            }
            "reorder" => {
                let from = command["from"].as_u64().ok_or("Queue position missing")? as usize;
                let to = command["to"].as_u64().ok_or("Queue position missing")? as usize;
                let expected = command
                    .get("expectedQueueRevision")
                    .map(|v| v.as_u64().ok_or("Invalid expected queue revision"))
                    .transpose()?;
                {
                    let mut s = self.inner.state.lock().unwrap();
                    reorder_queue_state(&mut s, from, to, expected)?;
                    s.revision += 1;
                }
                self.publish();
            }
            "restore_queue" => {
                let token = command["token"]
                    .as_str()
                    .filter(|token| !token.is_empty() && token.len() <= 64)
                    .ok_or("Queue undo token is missing")?;
                let undone_addition = {
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let undone = undo_queue_addition(&mut state, token)?;
                    if undone {
                        state.revision += 1;
                    } else {
                        check_queue_replacement_undo(&state, token)?;
                    }
                    undone
                };
                if undone_addition {
                    self.clear_preload();
                    self.publish();
                    self.prepare_next();
                } else {
                    self.clear_preload();
                    let mut position = 0.;
                    let mut restored = Ok(());
                    self.change(|s| match restore_queue_undo(s, &self.inner.store, token) {
                        Ok(saved) => {
                            self.cancel_locked(s);
                            position = saved;
                            begin_operation(
                                s,
                                operation_id.as_deref(),
                                "startup",
                                operation_received_at,
                                client_started_at_ms,
                                click_to_ipc_ms,
                                command_bytes,
                            );
                            s.queued_intent_epoch = s.queued_intent_epoch.wrapping_add(1);
                            s.queued_operation_id = None;
                            s.failed_occurrence_ids.clear();
                        }
                        Err(error) => restored = Err(error),
                    });
                    restored?;
                    self.start(None, position, false);
                }
            }
            "restore_queue_snapshot" => {
                let id = command["snapshotId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 64)
                    .ok_or("Queue snapshot ID is missing")?
                    .to_owned();
                let resume = command["resume"].as_bool();
                {
                    let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    check_queue_snapshot(&state, &id)?;
                }
                self.clear_preload();
                let mut restored = Ok((0., false, false));
                self.change(|s| {
                    match restore_queue_snapshot_state(s, &self.inner.store, &id, resume) {
                        Ok((_, paused)) => {
                            self.cancel_locked(s);
                            // A snapshot taken at the very end of a track has
                            // nothing left to resolve; settle it like a natural end.
                            // Defer all paused rows until the next resume command.
                            let finished = restore_needs_no_resolution(s, paused);
                            if !finished {
                                begin_operation(
                                    s,
                                    operation_id.as_deref(),
                                    "startup",
                                    operation_received_at,
                                    client_started_at_ms,
                                    click_to_ipc_ms,
                                    command_bytes,
                                );
                            }
                            s.queued_intent_epoch = s.queued_intent_epoch.wrapping_add(1);
                            s.queued_operation_id = None;
                            s.failed_occurrence_ids.clear();
                            restored = Ok((s.position, paused, finished));
                        }
                        Err(error) => restored = Err(error),
                    }
                });
                let (position, paused, finished) = restored?;
                if !finished {
                    self.start_with_pause(None, position, false, paused);
                }
            }
            "restore" => {
                let empty = self.inner.state.lock().unwrap().queue.is_empty();
                if empty {
                    let mut s = self.inner.state.lock().unwrap();
                    restore_state(&mut s, &command)?;
                    drop_unmarked_stations(&mut s, &self.inner.store);
                    drop(s);
                    self.publish();
                }
            }
            _ => return Err("Unsupported playback action".into()),
        }
        if matches!(
            action,
            "queue"
                | "remove"
                | "remove_many"
                | "reorder"
                | "sort_upcoming"
                | "shuffle"
                | "repeat"
                | "resume"
        ) {
            self.prepare_next();
        }
        if action != "play" && !matches!(action, "seek" | "volume") {
            self.change(|s| finish_external_queued_owner(s, action));
        }
        // Commit acceptance before releasing the command mutex. External play,
        // stop, and queue edits cannot replace this owner between its exact
        // occurrence snapshot and the registry commit. The callback follows the
        // same command -> registry lock order as the preparation permit above.
        commit_queued_playback(&command_guard, || self.queued_playback_acceptance(), commit)?;
        let mut result = self.snapshot_without_queue();
        if let Some(entries) = queued_entries {
            result["queuedEntryIds"] = json!(entries);
        }
        Ok(result)
    }
    fn refuse_unmarked_stations(&self, tracks: &[Track]) -> Result<(), String> {
        if tracks
            .iter()
            .any(|track| directory_radio::unmarked_station(&self.inner.store, track))
        {
            return Err("Choose a station in Discover stations to play it.".into());
        }
        Ok(())
    }
    fn validate_queue_structure(tracks: &[Track]) -> Result<(), String> {
        if tracks.iter().any(directory_radio::temporary) {
            return Err("Choose a station in Discover stations to play it.".into());
        }
        if tracks.is_empty() || tracks.len() > 10000 {
            return Err("A playback queue must contain 1–10000 tracks".into());
        }
        Ok(())
    }

    /// Row-local checks run only when this exact occurrence is being prepared
    /// or started. A preloaded local source carries its own asset proof because
    /// the queue Track may have had its local asset fields cleared meanwhile.
    async fn validate_activation_track(
        &self,
        track: Track,
        resolved: Option<&burrata_providers::playback_sources::ResolvedSource>,
    ) -> Result<(), String> {
        let proof = resolved_activation_proof(resolved)?;
        // Network-only rows need only the in-memory identity check. Avoid a
        // blocking-pool round trip when no database or filesystem work exists.
        if track.local_path.is_none() && proof.is_none() {
            return validate_activation_track(&self.inner.store, &track, None);
        }
        let store = self.inner.store.clone();
        tokio::task::spawn_blocking(move || {
            validate_activation_track(&store, &track, proof.as_ref())
        })
        .await
        .map_err(|_| "Playback activation validation failed".to_owned())?
    }
    fn start(&self, candidate: Option<Candidate>, position: f64, resume: bool) {
        self.start_with_pause(candidate, position, resume, false);
    }
    fn start_with_pause(
        &self,
        candidate: Option<Candidate>,
        position: f64,
        resume: bool,
        pause_when_ready: bool,
    ) {
        self.start_with_pause_and_resolved_source(
            candidate,
            position,
            resume,
            pause_when_ready,
            None,
            None,
        );
    }
    fn start_with_resolved_source(
        &self,
        resolved: burrata_providers::playback_sources::ResolvedSource,
        position: f64,
        pause_when_ready: bool,
    ) {
        let candidate = resolved.candidate.clone();
        self.start_with_pause_and_resolved_source(
            candidate,
            position,
            true,
            pause_when_ready,
            Some(resolved),
            None,
        );
    }
    fn start_with_pause_and_resolved_source(
        &self,
        candidate: Option<Candidate>,
        position: f64,
        resume: bool,
        pause_when_ready: bool,
        resolved_source: Option<burrata_providers::playback_sources::ResolvedSource>,
        startup_deadline: Option<Instant>,
    ) {
        let settings = self.inner.store.playback_settings();
        let configured_delay = settings.as_ref().map_or(0, |s| s.radio_beat_delay_seconds);
        let startup_budget = settings
            .map(|settings| {
                burrata_providers::playback_sources::effective_startup_budget(
                    settings.playback_startup_timeout(),
                )
            })
            .unwrap_or_else(|_| {
                burrata_providers::playback_sources::playback_resolution_deadline()
            });
        self.cancel();
        let position = {
            let mut state = self.inner.state.lock().unwrap();
            let index = state.index;
            if let Err(error) = hydrate_view_positions(&mut state, &self.inner.store, &[index]) {
                state.clear_current_marker();
                state.status = "failed".into();
                state.message = error;
                drop(state);
                self.publish();
                return;
            }
            if !state.may_open() {
                state.clear_current_marker();
                state.status = "paused".into();
                state.message = "Paused".into();
                state.position = 0.;
                state.revision += 1;
                drop(state);
                self.publish();
                return;
            }
            if state.track().is_some_and(|track| track.provider == "radio") {
                0.
            } else {
                position
            }
        };
        let (tx, rx) = watch::channel(false);
        let (
            g,
            track,
            session,
            initial_radio_metadata,
            recovery,
            startup_deadline,
            album_context,
            session_delay,
        ) = {
            let mut s = self.inner.state.lock().unwrap();
            let Some(track) = s.hydrate_selected_chapter_for_start() else {
                return;
            };
            let initial_radio_metadata = if resume {
                serde_json::from_value(s.radio_now["metadata"].clone()).ok()
            } else {
                None
            };
            s.startup_budget = startup_budget;
            s.pause_when_ready = pause_when_ready;
            s.cancel = Some(tx);
            #[cfg(test)]
            if let Some(entry) = s.entries.get(s.index).cloned() {
                s.opened.push(entry);
            }
            // A superseded decoder attempt must never report against the next
            // generation's operation or first-audio boundary.
            s.native_decoder_diagnostic = None;
            s.last_buffering = None;
            let reads_radio_delay = reads_radio_delay(resume, &s.session, &s.status);
            s.status = "resolving".into();
            s.natural_queue_end = false;
            s.message = "Finding audio…".into();
            s.position = position;
            s.offset = track.playback_range.as_ref().map_or(0., |r| r.start_time);
            s.end = track.playback_range.as_ref().map(|r| r.end_time);
            s.duration_verified = track.playback_range.is_some();
            s.duration = track
                .playback_range
                .as_ref()
                .map_or(track.duration_seconds.unwrap_or(0.), |r| {
                    r.end_time - r.start_time
                });
            if !resume {
                s.explicit_source = candidate.is_some();
                if candidate.is_none() {
                    s.preview_source_entry = None;
                }
                clear_native_stall_history(&mut s);
                s.healthy_output_since = None;
                s.replace_source_on_recovery = false;
                s.bypass_failed_local = false;
                s.startup_source_rescue = false;
                s.startup_rescue_generation = None;
                s.recorded_acquisition_attempted = Default::default();
                s.startup_primary_deadline = Default::default();
                s.startup_failed_sources.clear();
            } else {
                bind_startup_rescue_generation(&mut s);
            }
            s.candidate = candidate.clone();
            s.steady_http_stream = false;
            if !resume {
                s.quality = json!({});
            }
            s.station = None;
            clear_radio_display(&mut s);
            s.radio_history.clear();
            if !resume {
                s.radio_queue_history.clear();
                s.radio_occurrence_id = None;
                s.radio_metadata_identity = None;
            }
            if reads_radio_delay {
                s.radio_delay_seconds = configured_delay;
            }
            if !resume || s.session.is_empty() {
                s.decoder_diagnostics = None;
                s.recovery_deadline = None;
                s.recovered_audio_since = None;
                s.request_started = startup_deadline
                    .and_then(|deadline| deadline.checked_sub(startup_budget))
                    .unwrap_or_else(Instant::now);
                s.first_audio_ms = None;
                s.playback_startup_evidence = Default::default();
                s.source_ready_ms = None;
                s.operation_source_ready_ms = None;
                s.operation_first_audio_ms = None;
                reset_seek_metrics_for_start(&mut s, resume);
                s.buffering_count = 0;
                s.session = uuid::Uuid::new_v4().to_string();
                s.recorded = false;
            }
            s.revision += 1;
            (
                s.generation,
                track,
                s.session.clone(),
                initial_radio_metadata,
                s.recovery,
                restart_deadline(&s),
                s.entries
                    .get(s.index)
                    .and_then(|entry_id| s.loudness_queue_contexts.get(entry_id))
                    .cloned(),
                s.radio_delay_seconds,
            )
        };
        if let Ok(mut context) = self.inner.loudness_album_context.lock() {
            *context = album_context;
        }
        self.inner.output.tap().supersede_older_subscribers(g);
        // Audition only the user-selected source, without replacing the library
        // track or allowing its registered download to win this lookup. Keep
        // the intent bound to the queue occurrence through seek/recovery.
        let preview_candidate = {
            let state = self.inner.state.lock().unwrap();
            (state.preview_source_entry.as_ref() == state.entries.get(state.index))
                .then(|| candidate.as_ref())
                .flatten()
        };
        let track = if let Some(selected) = preview_candidate {
            burrata_providers::playback_sources::selected_preview_track(&track, selected)
        } else {
            self.track_with_registered_chapter_asset(&track)
        };
        // Sources are found for the song itself; the part of a video follows from the answer.
        let mut track = track;
        let last_section = burrata_providers::album_fallback::take_section(&mut track);
        self.publish();
        // This deadline includes reader/decoder readiness after URL resolution.
        // A successful first-audio event ends the watchdog permanently, so later
        // steady-playback buffering is not mistaken for a startup timeout.
        let first_pcm_claimed = Arc::new(AtomicBool::new(false));
        self.watch_startup_deadline(g, startup_deadline, rx.clone(), first_pcm_claimed.clone());
        let service = self.clone();
        burrata_core::rt::spawn(async move {
            let activation = if service.current(g) && !*rx.borrow() {
                service
                    .validate_activation_track(track.clone(), resolved_source.as_ref())
                    .await
            } else {
                Err("Cancelled".into())
            };
            let activation = if service.current(g) && !*rx.borrow() {
                activation
            } else {
                Err("Cancelled".into())
            };
            let result = if let Err(error) = activation {
                Err(error)
            } else if directory_radio::temporary(&track) {
                let source = service
                    .inner
                    .state
                    .lock()
                    .unwrap()
                    .directory_source(&track, recovery > 0);
                // Tests stop here: they never fetch a station.
                #[cfg(test)]
                if let Ok(source) = &source {
                    let input = source.source.input.clone();
                    service.inner.state.lock().unwrap().sources.push(input);
                    return;
                }
                source
            } else if let Some(resolved) = resolved_source {
                Ok(resolved)
            } else if recovery > 0 {
                if let Some(candidate) = candidate.as_ref() {
                    let (
                        operation_id,
                        seek_operation_id,
                        replace_on_recurrence,
                        source_swaps,
                        failed_candidates,
                    ) = {
                        let mut state = service.inner.state.lock().unwrap();
                        let matches_request = state.generation == g
                            && state.track().is_some_and(|current| current.id == track.id);
                        if matches_request && state.seek_requested.is_some() {
                            let recurrence = std::mem::take(&mut state.replace_source_on_recovery);
                            (
                                None,
                                state.seek_operation_id.clone(),
                                recurrence,
                                state.recurring_source_swaps,
                                state.failed_recurring_candidates.clone(),
                            )
                        } else if matches_request {
                            let recurrence = std::mem::take(&mut state.replace_source_on_recovery);
                            (
                                state.operation_id.clone(),
                                None,
                                recurrence,
                                state.recurring_source_swaps,
                                state.failed_recurring_candidates.clone(),
                            )
                        } else {
                            (None, None, false, 0, Vec::new())
                        }
                    };
                    let strict_recording_verification =
                        !service.inner.state.lock().unwrap().explicit_source;
                    let deadline = burrata_providers::playback_sources::PlaybackDeadline::at(
                        tokio::time::Instant::from_std(startup_deadline),
                    );
                    let replace_source =
                        service
                            .inner
                            .store
                            .playback_settings()
                            .is_ok_and(|settings| {
                                recovery_should_replace_source(
                                    recovery,
                                    !strict_recording_verification,
                                    &track,
                                    &settings,
                                    replace_on_recurrence,
                                    source_swaps,
                                )
                            });
                    if replace_source {
                        if let Ok(mut state) = service.inner.state.lock() {
                            if state.generation == g {
                                remember_failed_recurring_candidate(&mut state, candidate);
                                state.recurring_source_swaps = state
                                    .recurring_source_swaps
                                    .saturating_add(1)
                                    .min(MAX_RECURRING_SOURCE_SWAPS);
                            }
                        }
                        let mut excluded = failed_candidates;
                        let key = (candidate.provider.clone(), candidate.id.clone());
                        excluded.retain(|entry| entry != &key);
                        excluded.push(key);
                        if excluded.len() > MAX_RECURRING_SOURCE_SWAPS as usize {
                            excluded.remove(0);
                        }
                        let failed_candidates = excluded
                            .into_iter()
                            .map(|(provider, id)| {
                                burrata_providers::playback_sources::FailedPlaybackCandidate {
                                    provider,
                                    id,
                                }
                            })
                            .collect::<Vec<_>>();
                        // One refresh has failed. Spend the final recovery
                        // extraction on another verified source, excluding the
                        // failed ID, rather than repeating that ID indefinitely.
                        burrata_providers::playback_purpose::Purpose::OwnerListens.scope(burrata_providers::playback_sources::resolve_with_trace_context_excluding_until_attempt_limit(
                            &service.inner.store, &service.inner.acquisition, &track, None,
                            rx.clone(), operation_id, seek_operation_id, None,
                            &failed_candidates, deadline, 1,
                        )).await
                    } else {
                        let backoff = explicit_youtube_recovery_backoff(recovery, &track);
                        if !backoff.is_zero() {
                            let mut backoff_cancel = rx.clone();
                            tokio::select! {
                                biased;
                                _ = backoff_cancel.wait_for(|cancelled| *cancelled) => {}
                                _ = tokio::time::sleep(backoff) => {}
                            }
                        }
                        burrata_providers::playback_sources::recover_with_trace_context_until(
                            &service.inner.store,
                            &service.inner.acquisition,
                            &track,
                            candidate,
                            recovery >= 2,
                            rx.clone(),
                            operation_id,
                            seek_operation_id,
                            None,
                            deadline,
                            strict_recording_verification,
                        )
                        .await
                    }
                } else {
                    service.resolve(g, &track, candidate, rx.clone()).await
                }
            } else {
                service.resolve(g, &track, candidate, rx.clone()).await
            };
            if !service.current(g) || *rx.borrow() {
                return;
            }
            match result {
                Ok(resolved) => {
                    let lossless_only = {
                        let state = service.inner.state.lock().unwrap();
                        !state.explicit_source && state.first_audio_ms.is_none()
                    } && service.must_open_lossless(&track, &resolved);
                    let first_pcm_gate = {
                        let state = service.inner.state.lock().unwrap();
                        startup_pcm_deadline(&state, g, startup_deadline).map(|deadline| {
                            crate::native_output::FirstPcmGate {
                                generation: g,
                                deadline,
                                boundary_claimed: first_pcm_claimed.clone(),
                            }
                        })
                    };
                    if let Some(gate) = first_pcm_gate
                        .as_ref()
                        .filter(|gate| gate.deadline < startup_deadline)
                    {
                        service.watch_startup_deadline(
                            g,
                            gate.deadline,
                            rx.clone(),
                            first_pcm_claimed.clone(),
                        );
                    }
                    let burrata_providers::playback_sources::ResolvedSource {
                        mut source,
                        mut candidate,
                        quality,
                        station,
                        duration,
                        origin,
                    } = resolved;
                    let mut track = track;
                    let had_section = last_section.is_some();
                    let section = burrata_providers::album_fallback::section_range(
                        candidate.as_ref(),
                        last_section,
                    );
                    let section_changes = had_section || section.is_some();
                    if section.is_some() {
                        track.playback_range = section;
                    }
                    if let Some(candidate) = candidate.as_mut() {
                        attach_search_chapters(&track, candidate, duration);
                    }
                    let known_duration = track
                        .playback_range
                        .as_ref()
                        .map(|range| range.end_time - range.start_time)
                        .or(duration)
                        .or(track.duration_seconds);
                    let radio_delay = if station.is_some() && service.native_enabled() {
                        session_delay
                    } else {
                        0
                    };
                    let steady_http_stream =
                        steady_http_stream(&source.input, station.is_some(), known_duration);
                    let (offset, end) = service.resolved_source_bounds(&track, &source.input);
                    let loudness_settings =
                        crate::loudness_manager::load_settings(&service.inner.store)
                            .unwrap_or_default();
                    if service.native_enabled()
                        && loudness_settings.mode != crate::loudness::NormalizationMode::Off
                        && offset == 0.0
                        && end.is_none()
                    {
                        set_registered_native_opus_decode_policy(
                            &service.inner.store,
                            &mut source,
                            loudness_settings.mode,
                            crate::loudness::AudioRange {
                                start_seconds: offset,
                                end_seconds: end,
                            },
                        )
                        .await;
                    }
                    let (loudness_plan, loudness_status) = if service.native_enabled() {
                        let range = crate::loudness::AudioRange {
                            start_seconds: offset,
                            end_seconds: end,
                        };
                        let plan = match service.stream_loudness_plan(
                            &loudness_settings,
                            &track,
                            candidate.as_ref(),
                            &quality,
                            station.is_some(),
                            range,
                        ) {
                            Some(plan) => plan,
                            None => service.resolved_native_loudness_plan(
                                &loudness_settings,
                                &source,
                                &track,
                                station.as_ref(),
                                Some(rx.clone()),
                                range,
                                service
                                    .inner
                                    .loudness_album_context
                                    .lock()
                                    .ok()
                                    .and_then(|context| context.clone()),
                                true,
                            ),
                        };
                        let pending = plan.pending_status();
                        (plan, pending)
                    } else if loudness_settings.mode == crate::loudness::NormalizationMode::Off {
                        let status = crate::loudness_manager::LoudnessStatus::off();
                        (
                            crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                                status.clone(),
                            ),
                            status,
                        )
                    } else {
                        let status = crate::loudness_manager::LoudnessStatus::unavailable(
                                loudness_settings.mode,
                                "The active WebView audio route has not reported normalization capability",
                                None,
                            );
                        (
                            crate::loudness_manager::NativeNormalizationGainPlan::fixed(
                                status.clone(),
                            ),
                            status,
                        )
                    };
                    let buffered_audio = if station.is_none() {
                        service
                            .attach_buffered_audio(
                                g,
                                &track,
                                candidate.as_ref(),
                                &mut source,
                                burrata_providers::playback_sources::PlaybackDeadline::at(
                                    tokio::time::Instant::from_std(startup_deadline),
                                ),
                                rx.clone(),
                            )
                            .await
                    } else {
                        None
                    };
                    let volume = {
                        let s = service.inner.state.lock().unwrap();
                        if s.pause_when_ready {
                            0.0
                        } else {
                            s.volume
                        }
                    };
                    let chapter_candidate = origin
                        .permits_automatic_chapter_inspection()
                        .then(|| candidate.clone())
                        .flatten();
                    let mut autoplay_metadata_candidate: Option<Candidate> = None;
                    {
                        let mut s = service.inner.state.lock().unwrap();
                        if s.generation != g || *rx.borrow() {
                            return;
                        }
                        // YouTube autoplay entries start without music metadata; the
                        // extraction of this exact video supplies the empty fields.
                        if let Some(resolved_candidate) = candidate.as_ref() {
                            let index = s.index;
                            let now = chrono::Utc::now().to_rfc3339();
                            if let Some(queued) = s.queue.get_mut(index) {
                                if queued.id == track.id
                                    && burrata_providers::youtube_autoplay_metadata::fill_track(
                                        queued,
                                        resolved_candidate,
                                        &now,
                                    )
                                {
                                    autoplay_metadata_candidate = Some(resolved_candidate.clone());
                                }
                            }
                            if autoplay_metadata_candidate.is_some() {
                                s.queue_revision = s.queue_revision.wrapping_add(1);
                            }
                        }
                        // A YouTube row that still lacks its artist or album is
                        // looked up in the catalogs later, at low priority.
                        if let Some(queued) = s.queue.get(s.index) {
                            if autoplay_metadata_candidate.is_none()
                                && queued.id == track.id
                                && burrata_providers::youtube_enrichment::needs_enrichment(queued)
                            {
                                burrata_providers::youtube_enrichment_runner::request(&queued.id);
                            }
                        }
                        let decoder_diagnostic =
                            burrata_providers::playback_diagnostics::is_enabled().then(|| {
                                NativeDecoderDiagnosticContext {
                                    resolution_id: uuid::Uuid::new_v4().to_string(),
                                    native_operation_id: s.operation_id.clone(),
                                    provider: candidate
                                        .as_ref()
                                        .map(|candidate| candidate.provider.clone())
                                        .unwrap_or_else(|| track.provider.clone()),
                                    generation: g,
                                    request_started: s.request_started,
                                    decoder_started: Instant::now(),
                                }
                            });
                        s.native_decoder_diagnostic = decoder_diagnostic.clone();
                        note_startup_source_ready(&mut s, Instant::now());
                        if station.is_none() && offset == 0.0 && end.is_none() {
                            service.inner.stream_loudness.begin_resolved(
                                service.inner.output.tap(),
                                g,
                                &track,
                                candidate.as_ref(),
                                known_duration.unwrap_or(0.0),
                                &quality,
                            );
                            let server = crate::observed_analysis::server_identity(&quality);
                            let source = candidate.as_ref().or(server.as_ref());
                            service.inner.observed_analysis.begin_resolved(
                                service.inner.output.tap(),
                                g,
                                &track,
                                source,
                                known_duration.unwrap_or(0.0),
                                position,
                                &quality,
                            );
                            service.inner.observed_analysis.name_audio(
                                &service.inner.output.tap(),
                                g,
                                &track,
                                source,
                                &quality,
                            );
                        }
                        s.buffered_audio = buffered_audio;
                        s.candidate = candidate;
                        s.quality = quality;
                        s.buffering_count += 1;
                        s.status = "buffering".into();
                        service.inner.output.tap().radio_delay.configure(
                            g,
                            radio_delay,
                            station.is_some(),
                        );
                        service
                            .inner
                            .output
                            .tap()
                            .lossless_only
                            .set(g, lossless_only);
                        s.message = if radio_delay > 0 {
                            format!("Buffering {radio_delay} s of live radio…")
                        } else {
                            "Buffering audio…".into()
                        };
                        s.station = station.clone();
                        s.loudness_status = loudness_status;
                        s.opus_decoder_capability = active_opus_decoder_capability(&source);
                        s.steady_http_stream = steady_http_stream;
                        s.offset = offset;
                        s.end = end;
                        if section_changes {
                            set_section(&mut s, &track.playback_range);
                        }
                        if s.end.is_none() {
                            if let Some(duration) = duration {
                                s.duration = duration;
                            }
                        }
                        s.revision += 1;
                        let _ = service
                            .inner
                            .output
                            .send(OutputCommand::Volume(volume as f32));
                        if let Some(context) = decoder_diagnostic.as_ref() {
                            record_native_decoder_diagnostic(context, "decoder_start", None, None);
                        }
                        if let Err(message) =
                            service
                                .inner
                                .output
                                .send(OutputCommand::LoadWithNormalizationPlan {
                                    generation: g,
                                    startup_deadline,
                                    first_pcm_gate,
                                    allow_startup_reserve: !resume
                                        && offset == 0.
                                        && end.is_none()
                                        && station.is_none(),
                                    source,
                                    position: position + offset,
                                    end,
                                    plan: loudness_plan,
                                })
                        {
                            s.clear_current_marker();
                            s.status = "failed".into();
                            s.opus_decoder_capability = None;
                            s.message = message;
                            if let Some(context) = s.native_decoder_diagnostic.take() {
                                record_native_decoder_diagnostic(
                                    &context,
                                    "decoder_end",
                                    Some("failed"),
                                    Some("decoder"),
                                );
                            }
                        }
                    }
                    if let Some(autoplay_candidate) = autoplay_metadata_candidate {
                        let store = service.inner.store.clone();
                        burrata_core::rt::spawn_blocking(move || {
                            burrata_providers::youtube_autoplay_metadata::update_saved_row(
                                &store,
                                &autoplay_candidate,
                            );
                        });
                    }
                    service.publish();
                    if let Some(station) = station.filter(|_| !directory_radio::temporary(&track)) {
                        crate::playback_radio::spawn(
                            g,
                            station,
                            session.clone(),
                            initial_radio_metadata.clone(),
                            service.inner.output.tap(),
                            service.inner.store.clone(),
                            service.inner.history.clone(),
                            service.inner.audible.subscribe(),
                            rx.clone(),
                            service.inner.radio_events.clone(),
                        );
                    }
                    if let (Some(candidate), Ok(settings)) =
                        (chapter_candidate, service.inner.store.playback_settings())
                    {
                        let enriched_service = service.clone();
                        let track = track.clone();
                        burrata_core::rt::spawn(async move {
                            if let Some(candidate) =
                                burrata_providers::playback_sources::enrich_candidate_chapters(
                                    &track, candidate, &settings, rx,
                                )
                                .await
                            {
                                let mut state = enriched_service.inner.state.lock().unwrap();
                                if state.generation != g {
                                    return;
                                }
                                state.candidate = Some(candidate);
                                state.revision += 1;
                                drop(state);
                                enriched_service.publish();
                            }
                        });
                    }
                }
                Err(error) => {
                    let _command = service.inner.commands.lock().await;
                    service.recover_failure(g, &error, RecoveryTrigger::SourceResolution);
                }
            }
            drop(session);
        });
    }
    fn watch_startup_deadline(
        &self,
        g: u64,
        startup_deadline: Instant,
        mut cancel: watch::Receiver<bool>,
        first_pcm_claimed: Arc<AtomicBool>,
    ) {
        let deadline_service = self.clone();
        let mut startup_updates = self.subscribe();
        burrata_core::rt::spawn(async move {
            let ready = async {
                loop {
                    let finished = {
                        let value = startup_updates.borrow();
                        value["generation"].as_u64() != Some(g)
                            || !matches!(value["status"].as_str(), Some("resolving" | "buffering"))
                    };
                    if finished {
                        return;
                    }
                    if startup_updates.changed().await.is_err() {
                        return;
                    }
                }
            };
            let expired = tokio::select! {
                biased;
                _=cancel.wait_for(|cancelled|*cancelled)=>false,
                result=tokio::time::timeout_at(tokio::time::Instant::from_std(startup_deadline),ready)=>result.is_err(),
            };
            if expired {
                let _command = deadline_service.inner.commands.lock().await;
                if first_pcm_claimed.swap(true, Ordering::AcqRel) {
                    return;
                }
                deadline_service.expire_generation_checked(g, None);
            }
        });
    }

    async fn attach_buffered_audio(
        &self,
        generation: u64,
        track: &Track,
        candidate: Option<&Candidate>,
        source: &mut crate::native_output::AudioSource,
        deadline: burrata_providers::playback_sources::PlaybackDeadline,
        cancel: watch::Receiver<bool>,
    ) -> Option<BufferedAudioLease> {
        // The pinned relay connects directly. Honor an explicitly configured
        // proxy by retaining the decoder's existing transport.
        let proxy_configured = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()));
        if !self.native_enabled()
            || track.provider == "radio"
            || source.cenc.is_some()
            // The relay has its own client; these keep the engine's.
            || !source.transport.allows_external_reader()
            || !source.input.starts_with("https://")
            || proxy_configured
        {
            return None;
        }
        let candidate = candidate?.clone();
        let transport = self.inner.host.native_audio_transport()?;
        let store = self.inner.store.clone();
        let acquisition = self.inner.acquisition.clone();
        let track = track.clone();
        let refresh_track = track.clone();
        let refresh: crate::host::NativeSourceRefresh = Arc::new(move |deadline, cancel| {
            let store = store.clone();
            let acquisition = acquisition.clone();
            let track = refresh_track.clone();
            let candidate = candidate.clone();
            Box::pin(async move {
                let refreshed =
                    burrata_providers::playback_sources::recover_with_trace_context_until(
                        &store,
                        &acquisition,
                        &track,
                        &candidate,
                        false,
                        cancel,
                        Some(native_operation_id()),
                        None,
                        None,
                        deadline,
                        true,
                    )
                    .await?;
                if !refreshed.candidate.as_ref().is_some_and(|fresh| {
                    fresh.provider == candidate.provider && fresh.id == candidate.id
                }) {
                    return Err("The refreshed stream changed recording identity".into());
                }
                Ok(refreshed.source)
            })
        });
        let deadline = burrata_providers::playback_sources::PlaybackDeadline::at(
            deadline
                .instant()
                .min(tokio::time::Instant::now() + Duration::from_millis(750)),
        );
        let lease = transport
            .register_native_buffered_input(
                generation, &track.id, source, refresh, deadline, cancel,
            )
            .await
            .ok()?;
        source.input = lease.loopback_url().into();
        source.headers.clear();
        Some(lease)
    }

    async fn resolve(
        &self,
        g: u64,
        track: &Track,
        selected: Option<Candidate>,
        cancel: watch::Receiver<bool>,
    ) -> Result<burrata_providers::playback_sources::ResolvedSource, String> {
        if !self.current(g) {
            return Err("Cancelled".into());
        }
        let (operation_id, seek_operation_id) = {
            let state = self.inner.state.lock().unwrap();
            let matches_request = state.generation == g
                && state.track().is_some_and(|current| current.id == track.id);
            if matches_request && state.seek_requested.is_some() {
                (None, state.seek_operation_id.clone())
            } else if matches_request {
                (state.operation_id.clone(), None)
            } else {
                (None, None)
            }
        };
        let (deadline, bypass_local) = {
            let state = self.inner.state.lock().unwrap();
            (
                restart_deadline(&state),
                state.generation == g && state.bypass_failed_local,
            )
        };
        if bypass_local {
            return burrata_providers::playback_sources::resolve_remote_after_local_failure(
                &self.inner.store,
                &self.inner.acquisition,
                track,
                cancel,
                operation_id,
                seek_operation_id,
                None,
                burrata_providers::playback_sources::PlaybackDeadline::at(
                    tokio::time::Instant::from_std(deadline),
                ),
            )
            .await;
        }
        // The source resolver binds reviewed online identities after validating
        // local assets, so downloaded recordings never need an online lookup.
        let provider_attempts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let playback_startup_evidence = Arc::new(Mutex::new(
            burrata_core::playback_failure::PlaybackStartupEvidence::default(),
        ));
        let failed_sources = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (excluded, startup) = {
            let state = self.inner.state.lock().unwrap();
            if state.generation != g {
                return Err("Cancelled".into());
            }
            let startup = (state.first_audio_ms.is_none()
                && state.seek_requested.is_none()
                && state.recovery == 0)
                .then(
                    || burrata_providers::playback_sources::NativeStartupResolution {
                        generation: g,
                        rescue: state.startup_source_rescue,
                        monochrome_unavailable: state.startup_source_rescue
                            && state.failure_provider_attempts.iter().any(|a| {
                                a.provider
                                    == burrata_core::playback_failure::PlaybackProvider::Monochrome
                                    && a.http_status == Some(401)
                            }),
                        recorded_acquisition_attempted: state
                            .recorded_acquisition_attempted
                            .clone(),
                        primary_deadline: state.startup_primary_deadline.clone(),
                    },
                );
            (startup_rescue_exclusions(&state), startup)
        };
        let result =
            burrata_providers::playback_sources::resolve_excluding_with_failure_collectors(
                &self.inner.store,
                &self.inner.acquisition,
                track,
                selected,
                cancel,
                operation_id,
                seek_operation_id,
                None,
                &excluded,
                burrata_providers::playback_sources::PlaybackDeadline::at(
                    tokio::time::Instant::from_std(deadline),
                ),
                provider_attempts.clone(),
                failed_sources.clone(),
                playback_startup_evidence.clone(),
                startup,
            )
            .await;
        if let Ok(evidence) = playback_startup_evidence.lock() {
            if evidence.attempted || evidence.missing_download || evidence.verified_stream {
                if let Ok(mut state) = self.inner.state.lock() {
                    if state.generation == g && state.first_audio_ms.is_none() {
                        state.playback_startup_evidence.include(*evidence);
                    }
                }
            }
        }
        if result.is_err() {
            let failed = failed_sources
                .lock()
                .map(|items| items.clone())
                .unwrap_or_default();
            if let Ok(mut state) = self.inner.state.lock() {
                if state.generation == g {
                    for candidate in failed {
                        remember_startup_failed_source(
                            &mut state,
                            &candidate.provider,
                            &candidate.id,
                        );
                    }
                }
            }
        }
        if result.is_err() {
            let attempts = provider_attempts
                .lock()
                .map(|items| items.clone())
                .unwrap_or_default();
            if let Ok(mut state) = self.inner.state.lock() {
                if state.generation == g {
                    if state.failure_attempt_generation != Some(g) {
                        state.failure_attempt_generation = Some(g);
                        state.failure_provider_attempts.clear();
                    }
                    state.failure_provider_attempts.extend(attempts);
                    if state.failure_provider_attempts.len() > 32 {
                        let excess = state.failure_provider_attempts.len() - 32;
                        state.failure_provider_attempts.drain(0..excess);
                    }
                }
            }
        }
        if let Ok(source) = &result {
            // A user-chosen source that had to be replaced: tell the UI once.
            if let Some(notice) = source
                .candidate
                .as_ref()
                .and_then(|candidate| candidate.source_metadata.as_ref())
                .map(|metadata| &metadata["sourceNotice"])
                .filter(|notice| notice["message"].is_string())
            {
                self.inner.events.emit_json(
                    "playback-source-notice",
                    json!({"generation":g,"trackId":track.id,
                        "kind":notice["kind"],"message":notice["message"]}),
                );
            }
        }
        result
    }
    /// A queued chapter inherits its parent's path for immediate UI playback. If a
    /// chapter-specific excerpt has since been saved, prefer that registered asset.
    fn track_with_registered_chapter_asset(&self, track: &Track) -> Track {
        let mut track = track.clone();
        if burrata_providers::chapter_hydration::hydrate_chapter_range(&mut track).is_err()
            || track.provider != "chapter"
            || track.playback_range.is_none()
        {
            return track;
        }
        if track.provenance["chapter"].is_object()
            && track
                .local_path
                .as_deref()
                .is_some_and(|path| !burrata_core::local_source::is_file(Path::new(path)))
        {
            track.local_path = None;
            track.asset_id = None;
            track.local_availability = "missing".into();
        }
        if let Ok(Some(registered)) = self.inner.store.get_track(&track.id) {
            if registered.local_path.is_some() {
                let mut effective = track.clone();
                effective.local_path = registered.local_path;
                effective.asset_id = registered.asset_id;
                effective.local_availability = registered.local_availability;
                return effective;
            }
        }
        track
    }

    /// Return source-file bounds and classify cropped excerpt assets explicitly.
    /// Parent files use absolute chapter times; saved chapter excerpts use 0..length.
    fn source_bounds(&self, track: &Track) -> (f64, Option<f64>) {
        let asset = track
            .local_path
            .as_deref()
            .and_then(|path| self.inner.store.get_asset_by_path(path).ok().flatten());
        source_bounds_for_asset(track, asset.as_ref())
    }

    fn resolved_source_bounds(&self, track: &Track, input: &str) -> (f64, Option<f64>) {
        let asset = Path::new(input)
            .is_absolute()
            .then(|| self.inner.store.get_asset_by_path(input).ok().flatten())
            .flatten();
        source_bounds_for_asset(track, asset.as_ref())
    }

    fn watch_steady_buffering(
        &self,
        generation: u64,
        seek_serial: u64,
        buffering_count: u64,
        buffering_started: Instant,
    ) {
        let service = self.clone();
        let deadline = steady_buffering_deadline(buffering_started);
        let updates = service.inner.updates.subscribe();
        burrata_core::rt::spawn(async move {
            let watch_service = service.clone();
            let expired_owned_buffer =
                wait_for_steady_buffering_deadline(updates, deadline, move || {
                    let state = watch_service
                        .inner
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    steady_buffering_watch_matches(&state, generation, seek_serial, buffering_count)
                })
                .await;
            if !expired_owned_buffer {
                return;
            }
            let _command = service.inner.commands.lock().await;
            let still_owned = {
                let state = service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                steady_buffering_watch_matches(&state, generation, seek_serial, buffering_count)
            };
            if still_owned {
                service.recover_failure(
                    generation,
                    "Audio stalled for 15 seconds after playback started. Check the connection or choose another source.",
                    RecoveryTrigger::SteadyBufferingTimeout,
                );
            }
        });
    }
    /// "Skip lower quality" also holds for what the decoder finds in an automatic online source that promised
    /// lossless.
    fn must_open_lossless(
        &self,
        track: &Track,
        resolved: &burrata_providers::playback_sources::ResolvedSource,
    ) -> bool {
        crate::opened_format::promised_lossless(&resolved.quality)
            && burrata_providers::playback_sources::skips_lower_quality(
                resolved,
                burrata_core::audio_quality::current_target(),
            )
            && self.inner.store.playback_settings().is_ok_and(|settings| {
                !burrata_providers::playback_sources::source_resolution_is_pinned(
                    track, false, &settings, false,
                )
            })
    }
    fn recover_failure(&self, g: u64, message: &str, trigger: RecoveryTrigger) {
        // A lossy file found by the decoder is one unsuitable source, as if the lookup had known it.
        let refused = burrata_providers::playback_sources::find_lower_quality_refusal(message);
        let message = refused.unwrap_or(message);
        let trigger = if refused.is_some() {
            RecoveryTrigger::SourceResolution
        } else {
            trigger
        };
        let settings = self.inner.store.playback_settings().ok();
        let recovery = {
            let mut s = self.inner.state.lock().unwrap();
            if !matches!(s.status.as_str(), "resolving" | "buffering" | "playing")
                || s.cancel.as_ref().is_some_and(|cancel| *cancel.borrow())
                || !claim_recovery_failure_generation(&mut s, g)
            {
                return;
            }
            if pause_instead_of_retry(&mut s) {
                self.cancel_locked(&mut s);
                drop(s);
                self.publish();
                return;
            }
            // Resolution exhausts its own attempts. A decoder transport failure
            // can still happen between successful preflight and first audio, so
            // permit a bounded refresh within the original startup deadline.
            let local_fallback = settings
                .as_ref()
                .is_some_and(|settings| can_bypass_failed_local(&s, settings, message, trigger));
            if local_fallback {
                s.bypass_failed_local = true;
            }
            let can_recover = (s.first_audio_ms.is_some() || Instant::now() < restart_deadline(&s))
                && (local_fallback
                    || can_retry_failed_stream_at_stage(
                        &s,
                        message,
                        trigger == RecoveryTrigger::OutputFailed,
                    ));
            if s.first_audio_ms.is_some() || s.recovery > 0 {
                record_recovery_cause(&mut s, message);
            }
            let recurring_decision =
                if can_recover && failure_counts_as_native_transport_stall(trigger, message) {
                    record_recurring_transport_stall(&mut s, Instant::now())
                } else {
                    RecurringStallDecision::NoRepeatedStall
                };
            let locked_recurring_stall = can_recover
                && s.track().is_some_and(|track| {
                    recurring_stall_requires_terminal_failure(
                        recurring_decision,
                        track,
                        s.explicit_source,
                        settings.as_ref(),
                        s.station.is_some(),
                        s.seek_requested.is_some(),
                    )
                });
            if can_recover
                && recurring_decision != RecurringStallDecision::Exhausted
                && !locked_recurring_stall
            {
                let budget = s.startup_budget;
                let deadline = if s.first_audio_ms.is_none() {
                    s.request_started + budget
                } else {
                    Instant::now() + budget.max(burrata_core::playback_policy::RECOVERY_BUDGET)
                };
                s.recovery_deadline.get_or_insert(deadline);
                s.recovered_audio_since = None;
                s.healthy_output_since = None;
                s.replace_source_on_recovery =
                    recurring_decision == RecurringStallDecision::ReplaceSource;
                record_recovery_facts(&mut s, trigger);
                s.recovery += 1;
                Some((s.candidate.clone(), s.position))
            } else if settings
                .as_ref()
                .is_some_and(|settings| can_rescue_startup_source(&s, settings, message, trigger))
            {
                // The alternate shares the initiating first-audio deadline.
                // Keep its generation separate from same-source transport recovery.
                begin_startup_source_rescue(&mut s, trigger);
                record_startup_transition(&s, "startup_source_rescue");
                Some((None, s.position))
            } else {
                None
            }
        };
        if let Some((candidate, position)) = recovery {
            self.invalidate_candidate_preview_audio(candidate.as_ref());
            self.start(candidate, position, true);
        } else if let Some(next) = self.failed_track_skip(g, message) {
            let failure = {
                let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                state
                    .track()
                    .map(|track| startup_source_failure_snapshot(&state, track, message))
            };
            let mut state = self.inner.state.lock().unwrap();
            if let Err(error) = hydrate_view_positions(&mut state, &self.inner.store, &[next]) {
                let generation = state.generation;
                drop(state);
                self.fail(generation, &error);
                return;
            }
            self.cancel_locked(&mut state);
            let origin = state
                .failure_skip_origin
                .take()
                .or_else(|| state.operation_id.clone());
            begin_operation(
                &mut state,
                Some(&format!("native-{}", uuid::Uuid::new_v4())),
                "transition",
                Instant::now(),
                None,
                None,
                None,
            );
            state.failure_skip_origin = origin;
            state.clear_current_marker();
            state.index = next;
            state.recovery = 0;
            clear_current_source_failure(&mut state);
            state.last_skipped_track_failure = failure;
            state.revision += 1;
            drop(state);
            self.publish();
            self.start(None, 0., false);
        } else {
            self.fail(g, message);
        }
    }
    fn failed_track_skip(&self, generation: u64, message: &str) -> Option<usize> {
        if !should_skip_exhausted_failure(message) {
            return None;
        }
        let mut s = self.inner.state.lock().unwrap();
        match failed_track_next_index_exhausted(&mut s, generation, message) {
            Ok(Some(next)) => {
                record_track_failure(&mut s, generation, message, "skipped");
                Some(next)
            }
            Ok(None) => {
                record_track_failure(&mut s, generation, message, "queue_exhausted");
                None
            }
            Err(()) => None,
        }
    }
    fn invalidate_candidate_preview_audio(&self, candidate: Option<&Candidate>) {
        let (Some(candidate), Ok(settings)) = (candidate, self.inner.store.playback_settings())
        else {
            return;
        };
        self.inner
            .acquisition
            .invalidate_preview_audio(candidate, &settings);
    }
    fn fail(&self, g: u64, error: &str) {
        let mut s = self.inner.state.lock().unwrap();
        if s.generation != g {
            return;
        }
        s.buffered_audio = None;
        self.inner.audible.send_replace(false);
        if let Some(cancel) = s.cancel.take() {
            cancel.send_replace(true);
        }
        cancel_preload_state(&mut s);
        s.recovered_audio_since = None;
        s.healthy_output_since = None;
        s.replace_source_on_recovery = false;
        // Keep stop under the ownership lock so an older failure cannot stop a
        // newer load, and failed status cannot coexist with queued audible PCM.
        let _ = self.inner.output.send(OutputCommand::Stop);
        s.output_ready = false;
        s.opus_decoder_capability = None;
        s.pending_seek_generation = None;
        s.steady_http_stream = false;
        s.seek_watchdog_epoch = s.seek_watchdog_epoch.wrapping_add(1);
        s.crossfade_transition = None;
        s.clear_current_marker();
        s.status = "failed".into();
        s.natural_queue_end = false;
        s.message = clean_error(error);
        s.last_source_failure = s
            .track()
            .map(|track| startup_source_failure_snapshot(&s, track, error));
        s.revision += 1;
        drop(s);
        self.publish();
    }
    /// Deliver the first-audio event the isolated command sink never emits.
    #[cfg(feature = "test-isolation")]
    pub async fn report_output_started_for_tests(&self) {
        self.output_event(OutputEvent::Started {
            generation: self.generation(),
            first_pcm_at: None,
            duration: None,
            sample_rate: 8000,
            channels: 1,
            decoder: None,
        })
        .await;
    }

    async fn output_event(&self, event: OutputEvent) {
        let _command = self.inner.commands.lock().await;
        let mut sampled_at = None;
        let event = match event {
            OutputEvent::ProgressReady => {
                let Some((generation, seconds)) = self.inner.output.take_latest_progress() else {
                    return;
                };
                sampled_at = Some(system_time_ms());
                OutputEvent::Position {
                    generation,
                    seconds,
                }
            }
            event => event,
        };
        match event {
            OutputEvent::ProgressReady => return,
            OutputEvent::FadeEnded { generation } => {
                let asked = {
                    let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let asked = s.fading == Some(generation);
                    if asked {
                        s.fading = None;
                    }
                    asked
                };
                if asked {
                    if let Err(error) = self.pause_now() {
                        eprintln!("could not pause after the fade: {error}");
                    }
                }
            }
            OutputEvent::GaplessCompleted {
                from_generation,
                to_generation,
                position,
            } => {
                if !self.native_enabled() || !burrata_providers::playback_diagnostics::is_enabled()
                {
                    return;
                }
                let observation = {
                    let state = self.inner.state.lock().unwrap();
                    gapless_completion_diagnostic(&state, from_generation, to_generation, position)
                };
                if let Some((snapshot, moment)) = observation {
                    burrata_providers::playback_diagnostics::record_native_snapshot(
                        &snapshot, moment,
                    );
                }
            }
            OutputEvent::CrossfadeStarted {
                from_generation,
                to_generation,
            } => {
                let mut s = self.inner.state.lock().unwrap();
                let valid = s.generation == from_generation
                    && matches!(s.status.as_str(), "playing" | "paused")
                    && s.preload.as_ref().is_some_and(|p| {
                        p.generation == to_generation
                            && preload_entry(&s, p.index) == Some(&p.entry)
                    });
                if !valid {
                    return;
                }
                let Some(from_entry) = s.entries.get(s.index).cloned() else {
                    return;
                };
                let Some(to_entry) = s.preload.as_ref().map(|p| p.entry.clone()) else {
                    return;
                };
                // Stage ownership but publish only after Started adopts the incoming
                // occurrence; consumers never see a transition on the old entry.
                s.crossfade_transition = Some(NativeCrossfadeTransition {
                    from_generation,
                    to_generation,
                    from_entry,
                    to_entry,
                    progress: 0.0,
                });
            }
            OutputEvent::CrossfadeProgress {
                from_generation,
                to_generation,
                progress,
            } => {
                let mut s = self.inner.state.lock().unwrap();
                let Some(complete) =
                    update_crossfade_progress(&mut s, from_generation, to_generation, progress)
                else {
                    return;
                };
                s.revision += 1;
                let prepare = complete && s.status == "playing";
                drop(s);
                self.publish();
                if prepare {
                    self.prepare_next();
                }
            }
            OutputEvent::NormalizationSelected {
                generation,
                output_channels: _,
                status,
            } => {
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if apply_normalization_selection(&mut state, generation, status) {
                    let publish = state.generation == generation;
                    drop(state);
                    if publish {
                        self.publish();
                    }
                }
            }
            OutputEvent::StartupDeadlineElapsed { generation } => {
                self.expire_generation_checked(generation, None);
            }
            OutputEvent::Started {
                generation,
                first_pcm_at,
                duration,
                sample_rate,
                channels,
                decoder,
            } => {
                if !self.current(generation) && !self.adopt_preload(generation) {
                    return;
                }
                let mut s = self.inner.state.lock().unwrap();
                if s.generation != generation || matches!(s.status.as_str(), "idle" | "failed") {
                    return;
                }
                // Heard now: a seek or reconnect may not stop it any more.
                self.inner.output.tap().lossless_only.set(generation, false);
                let pause_on_ready = s.pause_when_ready || s.status == "paused";
                let restore_volume = s.volume;
                let decoder_diagnostic = s.native_decoder_diagnostic.take();
                self.inner
                    .audible
                    .send_replace(!pause_on_ready && s.volume > 0.);
                {
                    s.output_ready = true;
                    s.pending_seek_generation = None;
                    s.seek_watchdog_epoch = s.seek_watchdog_epoch.wrapping_add(1);
                    note_audio_started(&mut s);
                    let first_pcm_at = first_pcm_at.unwrap_or_else(Instant::now);
                    if s.first_audio_ms.is_none() {
                        s.first_audio_ms = Some(
                            first_pcm_at
                                .saturating_duration_since(s.request_started)
                                .as_millis() as u64,
                        );
                    }
                    if s.operation_first_audio_ms.is_none() {
                        s.operation_first_audio_ms = s.operation_received_at.map(|at| {
                            first_pcm_at.saturating_duration_since(at).as_millis() as u64
                        });
                    }
                    s.status = if pause_on_ready { "paused" } else { "playing" }.into();
                    if s.recovery > 0 && s.recovered_audio_since.is_none() {
                        let position = s.position;
                        s.recovered_audio_since = Some((Instant::now(), position));
                    }
                    if (has_native_stall_history(&s) || !s.failed_occurrence_ids.is_empty())
                        && s.healthy_output_since.is_none()
                    {
                        s.healthy_output_since = Some((Instant::now(), s.position, s.seek_serial));
                    }
                    s.message = if pause_on_ready {
                        "Paused"
                    } else {
                        "Playing audio"
                    }
                    .into();
                    s.pause_when_ready = false;
                    if s.end.is_none() {
                        if let Some(duration) = duration {
                            s.duration = duration;
                            s.duration_verified = true;
                        }
                    }
                    crate::opened_format::apply(
                        &mut s.quality,
                        decoder.as_ref().and_then(|decoder| decoder.opened.as_ref()),
                        decoder
                            .as_ref()
                            .is_some_and(|decoder| decoder.decoder_kind == "ffmpeg"),
                        sample_rate,
                        channels,
                    );
                    if let Some(mut decoder) = decoder {
                        decoder.codec_hint = s.quality["codec"]
                            .as_str()
                            .map(str::to_owned)
                            .or(decoder.codec_hint);
                        s.decoder_diagnostics = Some(decoder);
                    }
                }
                if pause_on_ready {
                    let _ = self.inner.output.send(OutputCommand::Pause);
                    let _ = self
                        .inner
                        .output
                        .send(OutputCommand::Volume(restore_volume as f32));
                }
                s.revision += 1;
                drop(s);
                if let Some(context) = decoder_diagnostic.as_ref() {
                    record_native_decoder_diagnostic(
                        context,
                        "decoder_end",
                        Some("success"),
                        Some("decoder"),
                    );
                }
                self.publish();
                if !pause_on_ready {
                    self.record_started();
                    self.cache_current_artwork(generation);
                    let crossfading = self
                        .inner
                        .state
                        .lock()
                        .unwrap()
                        .crossfade_transition
                        .is_some();
                    if !crossfading {
                        self.prepare_next();
                    }
                }
            }
            OutputEvent::Position {
                generation,
                seconds,
            } => {
                if !self.current(generation) {
                    return;
                }
                let (position, duration, revision, save, lite, buffering) = {
                    let mut s = self.inner.state.lock().unwrap();
                    if s.generation != generation
                        || !matches!(s.status.as_str(), "playing" | "paused" | "buffering")
                    {
                        return;
                    }
                    s.position = (seconds - s.offset).max(0.);
                    if s.end.is_none() && s.station.is_none() {
                        s.duration = s.duration.max(s.position);
                    }
                    // Submitted PCM can still be draining after Pause or an
                    // underrun. Do not treat that tail as healthy recovery.
                    if s.status == "playing" {
                        if s.recovery > 0 && s.recovered_audio_since.is_none() {
                            s.recovered_audio_since = Some((Instant::now(), s.position));
                        }
                        if (has_native_stall_history(&s) || !s.failed_occurrence_ids.is_empty())
                            && s.healthy_output_since.is_none()
                        {
                            s.healthy_output_since =
                                Some((Instant::now(), s.position, s.seek_serial));
                        }
                        if s.recovered_audio_since.is_some_and(|(started, position)| {
                            started.elapsed() >= Duration::from_secs(5)
                                && s.position - position >= 5.
                        }) {
                            s.recovery = 0;
                            s.recovery_deadline = None;
                            s.recovered_audio_since = None;
                        }
                        if native_recovery_output_is_healthy(
                            s.healthy_output_since,
                            Instant::now(),
                            s.position,
                            s.seek_serial,
                        ) {
                            clear_native_stall_history(&mut s);
                            s.failed_occurrence_ids.clear();
                            s.healthy_output_since = None;
                        }
                    }
                    s.revision += 1;
                    let save = s.last_saved.elapsed() > Duration::from_secs(10);
                    if save {
                        s.last_saved = Instant::now();
                    }
                    (
                        s.position,
                        s.duration,
                        s.revision,
                        save,
                        s.chapter(),
                        s.status == "buffering",
                    )
                };
                self.inner.events.emit_json("native-playback-position",json!({"generation":generation,"revision":revision,"position":position,"positionSampledAtMs":sampled_at,"duration":duration,"buffering":buffering,"chapter":lite}));
                self.inner.updates.send_modify(|snapshot| {
                    if snapshot["generation"].as_u64() == Some(generation) {
                        snapshot["position"] = json!(position);
                        snapshot["positionSampledAtMs"] = json!(sampled_at);
                        snapshot["duration"] = json!(duration);
                        snapshot["revision"] = json!(revision);
                        snapshot["chapter"] = lite;
                    }
                });
                if self.native_enabled() && burrata_providers::playback_diagnostics::is_enabled() {
                    let snapshot = self.inner.updates.borrow();
                    if snapshot["generation"].as_u64() == Some(generation) {
                        burrata_providers::playback_diagnostics::record_native_snapshot(
                            &snapshot,
                            burrata_providers::playback_diagnostics::NativeDiagnosticMoment::Progress,
                        );
                    }
                }
                if save {
                    self.persist();
                }
            }
            OutputEvent::Buffering {
                generation,
                diagnostics,
            } => {
                let adopted = !self.current(generation) && self.adopt_preload(generation);
                let mut s = self.inner.state.lock().unwrap();
                if !apply_buffering_event(&mut s, generation, diagnostics) {
                    return;
                }
                let delay = self.inner.output.tap().radio_delay.seconds(generation);
                if delay > 0 && s.first_audio_ms.is_none() {
                    s.message = format!("Buffering {delay} s of live radio…");
                }
                s.recovered_audio_since = None;
                s.healthy_output_since = None;
                let preload_deadline = adopted.then(|| s.request_started + s.startup_budget);
                let steady_watch = steady_buffering_watch_matches(
                    &s,
                    generation,
                    s.seek_serial,
                    s.buffering_count,
                )
                .then_some((
                    s.generation,
                    s.seek_serial,
                    s.buffering_count,
                    Instant::now(),
                ));
                self.inner.audible.send_replace(false);
                drop(s);
                self.publish();
                if let Some(deadline) = preload_deadline {
                    self.watch_preload_startup(generation, deadline);
                } else {
                    // Speculative readers never compete with recovery of the
                    // active occurrence. Started will prepare the next again.
                    self.clear_preload();
                }
                if let Some((generation, seek_serial, buffering_count, buffering_started)) =
                    steady_watch
                {
                    self.watch_steady_buffering(
                        generation,
                        seek_serial,
                        buffering_count,
                        buffering_started,
                    );
                }
            }
            OutputEvent::Ended { generation } => {
                if self.current(generation) {
                    let (premature, eof_snapshot, seek_without_audio) = {
                        let s = self.inner.state.lock().unwrap();
                        if matches!(s.status.as_str(), "failed" | "paused" | "idle" | "ended") {
                            return;
                        }
                        (
                            ended_prematurely(&s),
                            (self.native_enabled()
                                && burrata_providers::playback_diagnostics::is_enabled()
                                && s.generation == generation)
                                .then(|| s.snapshot(true, false)),
                            seek_ended_without_audio(&s, generation),
                        )
                    };
                    if premature {
                        if let Some(eof_snapshot) = eof_snapshot {
                            burrata_providers::playback_diagnostics::record_native_snapshot(
                                &eof_snapshot,
                                burrata_providers::playback_diagnostics::NativeDiagnosticMoment::PrematureEof,
                            );
                        }
                        self.recover_failure(
                            generation,
                            "Audio stream ended before the recording finished",
                            RecoveryTrigger::PrematureEnded,
                        );
                    } else {
                        let duration = {
                            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                            // A chapter/range end and a radio disconnect do not
                            // establish whole-track coverage.
                            (!seek_without_audio
                                && state.offset == 0.0
                                && state.end.is_none()
                                && state.station.is_none())
                            .then_some(state.position)
                        };
                        if let Some(duration) = duration {
                            let tap = self.inner.output.tap();
                            let _ = burrata_core::rt::spawn_blocking(move || {
                                tap.mark_verified_end(generation, duration)
                            })
                            .await;
                        }
                        if !self.current(generation) {
                            return;
                        }
                        let eof_snapshot = {
                            let mut state = self.inner.state.lock().unwrap();
                            if !finish_clean_eof(&mut state, generation, seek_without_audio) {
                                return;
                            }
                            (self.native_enabled()
                                && burrata_providers::playback_diagnostics::is_enabled())
                            .then(|| state.snapshot(true, false))
                        };
                        if let Some(eof_snapshot) = eof_snapshot {
                            burrata_providers::playback_diagnostics::record_native_snapshot(
                                &eof_snapshot,
                                if duration.is_some() {
                                    burrata_providers::playback_diagnostics::NativeDiagnosticMoment::CleanEof
                                } else {
                                    burrata_providers::playback_diagnostics::NativeDiagnosticMoment::OutputEnded
                                },
                            );
                        }
                        self.advance(1, true);
                    }
                }
            }
            OutputEvent::DeviceLost {
                generation,
                position,
                reason,
            } => {
                if self.current(generation) {
                    let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if !apply_device_lost(&mut s, generation, position, &reason) {
                        return;
                    }
                    self.inner.audible.send_replace(false);
                    drop(s);
                    self.publish();
                }
            }
            OutputEvent::Interrupted { generation } => {
                let restart = {
                    let mut s = self.inner.state.lock().unwrap();
                    if s.generation != generation {
                        return;
                    }
                    s.output_ready = false;
                    if s.fading.take().is_some() {
                        s.status = "paused".into();
                        s.message = "Paused".into();
                        s.revision += 1;
                    }
                    if matches!(s.status.as_str(), "playing" | "buffering") {
                        Some((s.candidate.clone(), s.position))
                    } else {
                        None
                    }
                };
                if let Some((candidate, position)) = restart {
                    self.start(candidate, position, true);
                }
            }
            OutputEvent::LocalStorageFailed { generation, fault } => {
                // Future local faults are only emitted once output selected that preload.
                if !self.current(generation) && !self.adopt_preload(generation) {
                    return;
                }
                let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if apply_local_storage_failure(&mut s, generation, fault) {
                    self.inner.audible.send_replace(false);
                    let _ = self.inner.output.send(OutputCommand::Stop);
                    drop(s);
                    self.publish();
                }
            }
            OutputEvent::Failed {
                generation,
                message,
            } => {
                if !self.current(generation) && !self.adopt_preload(generation) {
                    return;
                }
                let decoder_diagnostic = {
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    (state.generation == generation)
                        .then(|| state.native_decoder_diagnostic.take())
                        .flatten()
                };
                if let Some(context) = decoder_diagnostic.as_ref() {
                    record_native_decoder_diagnostic(
                        context,
                        "decoder_end",
                        Some("failed"),
                        Some("decoder"),
                    );
                }
                if message == burrata_core::playback_policy::INCOMPLETE_HTTP_AUDIO {
                    let paused_candidate = {
                        let mut s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        if s.generation == generation && s.status == "paused" {
                            let candidate = s.candidate.clone();
                            // A failure can arrive just after Pause. Keep the
                            // occurrence paused and refresh its source on Resume.
                            self.cancel_locked(&mut s);
                            s.revision += 1;
                            Some(candidate)
                        } else {
                            None
                        }
                    };
                    if let Some(candidate) = paused_candidate {
                        self.invalidate_candidate_preview_audio(candidate.as_ref());
                        self.publish();
                        return;
                    }
                }
                self.recover_failure(generation, &message, RecoveryTrigger::OutputFailed);
            }
        }
    }
    /// Refresh a not-yet-started preload after crossfade preferences change.
    /// An already audible overlap keeps its latched configuration.
    pub fn crossfade_settings_changed(&self) {
        let service = self.clone();
        burrata_core::rt::spawn(async move {
            let _command = service.inner.commands.lock().await;
            let invalidated = {
                let mut state = service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                invalidate_preload_for_settings_change(&mut state)
            };
            if let Some((generation, abandoned, reprepare)) = invalidated {
                if let Some(abandoned) = abandoned {
                    service.inner.observed_analysis.cancel_generation(abandoned);
                    service.inner.stream_loudness.cancel_generation(abandoned);
                }
                let _ = service
                    .inner
                    .output
                    .send(OutputCommand::ClearPreload { generation });
                if reprepare {
                    service.prepare_next();
                }
            }
        });
    }

    fn clear_preload(&self) {
        let mut s = self.inner.state.lock().unwrap();
        let abandoned_generation = s.preload.as_ref().map(|preload| preload.generation);
        let active_generation = s.generation;
        cancel_preload_state(&mut s);
        drop(s);
        self.clear_output_preload(active_generation, abandoned_generation);
    }
    fn clear_output_preload(&self, active_generation: u64, abandoned_generation: Option<u64>) {
        if let Some(generation) = abandoned_generation {
            self.inner.observed_analysis.cancel_generation(generation);
            self.inner.stream_loudness.cancel_generation(generation);
        }
        let _ = self.inner.output.send(OutputCommand::ClearPreload {
            generation: active_generation,
        });
    }
    fn watch_preload_startup(&self, generation: u64, deadline: Instant) {
        let service = self.clone();
        let mut updates = self.subscribe();
        burrata_core::rt::spawn(async move {
            let wait = async {
                loop {
                    {
                        let value = updates.borrow();
                        if value["generation"].as_u64() != Some(generation)
                            || !matches!(value["status"].as_str(), Some("resolving" | "buffering"))
                        {
                            return;
                        }
                    }
                    if updates.changed().await.is_err() {
                        return;
                    }
                }
            };
            if tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), wait)
                .await
                .is_err()
            {
                let _command = service.inner.commands.lock().await;
                service.expire_generation_checked(generation, None);
            }
        });
    }
    fn request_soft_next(&self, seconds: u8) -> bool {
        let index = {
            let state = self.inner.state.lock().unwrap();
            queue_next(state.queue.len(), state.index, &state.repeat, 1, false)
        };
        index.is_some_and(|index| {
            self.request_soft_transition(index, seconds, &mut None, ManualFadeKind::Next)
        })
    }

    fn request_soft_transition(
        &self,
        index: usize,
        seconds: u8,
        replacement: &mut Option<PlaybackSelection>,
        kind: ManualFadeKind,
    ) -> bool {
        let replace_preload = {
            let state = self.inner.state.lock().unwrap();
            if state.status != "playing"
                || state.station.is_some()
                || state.crossfade_transition.is_some()
                || state.end.is_some()
                || state.offset != 0.0
                || state.quality["sourceKind"] == "approximateAlbumExcerpt"
                || (replacement.is_none() && index == state.index)
                || !state.track().is_some_and(track_can_fade)
                || !manual_fade_target_can_fade(
                    &state,
                    &self.inner.store,
                    replacement.as_ref(),
                    index,
                )
            {
                return false;
            }
            if replacement.is_none()
                && state
                    .manual_fade
                    .as_ref()
                    .is_some_and(|pending| pending.replacement.is_none() && pending.index == index)
            {
                return true;
            }
            let natural = directory_radio::next_on_its_own(&state, state.index, true);
            replacement.is_some() || state.manual_fade.is_some() || natural != Some(index)
        };
        if replace_preload {
            self.clear_preload();
        }
        let startup_budget = self
            .inner
            .store
            .playback_settings()
            .map(|settings| {
                burrata_providers::playback_sources::effective_startup_budget(
                    settings.playback_startup_timeout(),
                )
            })
            .unwrap_or_else(|_| {
                burrata_providers::playback_sources::playback_resolution_deadline()
            });
        let started = tokio::time::Instant::now();
        let startup_deadline = started + startup_budget;
        // Soft selection can keep the current track audible briefly. Leave
        // foreground resolution most of the original click-to-audio budget
        // when the new source is not ready for the fade.
        let soft_deadline = started + (startup_budget / 2).min(Duration::from_secs(4));
        let preparation = match kind {
            ManualFadeKind::Next => PreloadResolution::ManualNext { startup_deadline },
            ManualFadeKind::TrackSelection => PreloadResolution::ManualSelection {
                startup_deadline,
                soft_deadline,
            },
        };
        let claimed = Arc::new(AtomicBool::new(false));
        {
            let mut state = self.inner.state.lock().unwrap();
            let entry = if replacement.is_some() {
                uuid::Uuid::new_v4().to_string()
            } else {
                state.entries[index].clone()
            };
            if state
                .preload
                .as_ref()
                .is_some_and(|preload| preload.crossfade_seconds.is_none())
            {
                return false;
            }
            let request = PendingManualFade {
                index,
                entry,
                seconds,
                preparation,
                claimed: claimed.clone(),
                replacement: replacement.take(),
            };
            if let Some(preload) = state.preload.as_ref() {
                request.start_fade(&self.inner.output, state.generation, preload);
            }
            state.clear_current_marker();
            state.manual_fade = Some(request);
        }
        self.prepare_next();

        let service = self.clone();
        burrata_core::rt::spawn(async move {
            tokio::time::sleep_until(soft_deadline).await;
            service.fallback_manual_fade(&claimed).await;
        });
        true
    }

    async fn fallback_manual_fade(&self, claimed: &Arc<AtomicBool>) {
        let _command = self.inner.commands.lock().await;
        let fallback = {
            let mut state = self.inner.state.lock().unwrap();
            if !state
                .manual_fade
                .as_ref()
                .is_some_and(|request| Arc::ptr_eq(&request.claimed, claimed))
                || claimed.swap(true, Ordering::AcqRel)
            {
                return;
            }
            state
                .manual_fade
                .take()
                .filter(|_| matches!(state.status.as_str(), "playing" | "buffering"))
        };
        if let Some(request) = fallback {
            self.start_manual_target(request);
        }
    }

    fn start_manual_target(&self, request: PendingManualFade) {
        let startup_deadline = request.preparation.deadline().into_std();
        let candidate = {
            let mut state = self.inner.state.lock().unwrap();
            if request.replacement.is_none()
                && state
                    .queue
                    .get(request.index)
                    .is_some_and(directory_radio::temporary)
            {
                // The queue changed under the request: move on as if nobody had asked.
                drop(state);
                self.advance(1, true);
                return;
            }
            if request.replacement.is_none() {
                if let Err(error) =
                    hydrate_view_positions(&mut state, &self.inner.store, &[request.index])
                {
                    let generation = state.generation;
                    drop(state);
                    self.fail(generation, &error);
                    return;
                }
            }
            self.cancel_locked(&mut state);
            let candidate = request.activate(&mut state);
            state.revision += 1;
            candidate
        };
        self.publish();
        self.start_with_pause_and_resolved_source(
            candidate,
            0.,
            false,
            false,
            None,
            Some(startup_deadline),
        );
    }

    fn prepare_next(&self) {
        let (owner, track, candidate, cancel, manual, following) = {
            let mut s = self.inner.state.lock().unwrap();
            if s.status != "playing"
                || s.station.is_some()
                || s.pause_at_end()
                || s.preload_cancel.is_some()
                || s.crossfade_transition.is_some()
            {
                return;
            }
            let next = s
                .manual_fade
                .as_ref()
                .map(|request| request.index)
                .or_else(|| directory_radio::next_on_its_own(&s, s.index, true));
            let Some(index) = next else {
                return;
            };
            if s.manual_fade
                .as_ref()
                .is_none_or(|request| request.replacement.is_none())
            {
                let mut positions = vec![s.index, index];
                if let Some(following) = directory_radio::next_on_its_own(&s, index, true) {
                    positions.push(following);
                }
                if hydrate_view_positions(&mut s, &self.inner.store, &positions).is_err() {
                    return;
                }
            }
            let replacement = s
                .manual_fade
                .as_ref()
                .and_then(|request| request.replacement.as_ref());
            let (track, candidate) = replacement.map_or_else(
                || (s.queue[index].clone(), None),
                |selection| (selection.tracks[index].clone(), selection.candidate.clone()),
            );
            // A part of a full-album video starts when it is its turn, not ahead of it.
            let part = burrata_providers::album_fallback::take_section(&mut track.clone());
            if track.provider == "radio" || part.is_some() {
                return;
            }
            let (tx, rx) = watch::channel(false);
            s.preload_cancel = Some(tx.clone());
            let preparing = NextPreparationInfo {
                generation: s.generation,
                entry: preload_entry(&s, index)
                    .expect("prepared queue occurrence has an entry")
                    .clone(),
                track_id: track.id.clone(),
                status: "preparing",
                source: None,
                ready_at_ms: None,
                failure_reason: None,
            };
            s.next_preparation = Some(preparing);
            let owner = PreloadPreparationOwner {
                generation: s.generation,
                index,
                entry: preload_entry(&s, index)
                    .expect("prepared queue occurrence has an entry")
                    .clone(),
                cancel: tx,
            };
            let manual = s.manual_fade.is_some();
            let following = if manual {
                None
            } else {
                directory_radio::next_on_its_own(&s, index, true)
                    .filter(|next| *next != index && *next != s.index)
                    .and_then(|next| s.queue.get(next))
                    .filter(|next| next.id != track.id && next.local_path.is_none())
                    .cloned()
            };
            (owner, track, candidate, rx, manual, following)
        };
        let track = self.track_with_registered_chapter_asset(&track);
        let service = self.clone();
        let window_seconds = configured_preparation_window_seconds();
        let operation_id = format!("preparation:{}", uuid::Uuid::new_v4());
        let trace = burrata_providers::playback_sources::SourceTrace::new(
            Some(operation_id.clone()),
            None,
            None,
        );
        burrata_core::rt::spawn(async move {
            let span = burrata_providers::playback_sources::TraceSpan::begin(
                trace.clone(),
                "other",
                "next_preparation_start",
                "next_preparation_end",
            );
            let preparation_current = {
                let state = service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                preload_preparation_is_current(&state, &owner)
            };
            if !preparation_current {
                span.finish(if *cancel.borrow() {
                    "cancelled"
                } else {
                    "obsolete"
                });
                return;
            }
            let activation = service.validate_activation_track(track.clone(), None).await;
            let preparation_current = {
                let state = service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                preload_preparation_is_current(&state, &owner)
            };
            if !preparation_current {
                span.finish(if *cancel.borrow() {
                    "cancelled"
                } else {
                    "obsolete"
                });
                return;
            }
            if let Err(error) = activation {
                let mut state = service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let _ = finish_preload_resolution(
                    &mut state,
                    &owner,
                    Err::<burrata_providers::playback_sources::ResolvedSource, _>(error),
                );
                span.finish("failed");
                return;
            }
            if let Some(following) = following {
                let store = service.inner.store.clone();
                let cancel = cancel.clone();
                burrata_core::rt::spawn(async move {
                    burrata_providers::playback_sources::warm_following_release_metadata(
                        &store, &following, cancel,
                    )
                    .await;
                });
            }
            trace.event(
                "next_preparation_policy",
                "other",
                json!({
                    "windowSeconds":window_seconds,"generation":owner.generation,
                    "localSource":track.local_path.is_some(),
                    "directOwnSource":burrata_providers::playback_sources::known_direct_youtube_source(&track),
                }),
            );
            let mut updates = service.subscribe();
            let mut stop_discovery = None;
            // Use the full idle lead time to warm stable provider results.
            // This remains explicitly search/identity-only; the 45s deadline
            // does not authorize returning an old signed URL at handoff.
            let direct_own_source =
                burrata_providers::playback_sources::known_direct_youtube_source(&track);
            if !manual && track.local_path.is_none() && candidate.is_none() && !direct_own_source {
                let background_service = service.clone();
                let background_track = track.clone();
                let background_owner_cancel = cancel.clone();
                let background_trace = trace.clone();
                let (discovery_stop, discovery_cancel) = watch::channel(false);
                stop_discovery = Some(discovery_stop.clone());
                let discovery_stop_for_owner = discovery_stop.clone();
                burrata_core::rt::spawn(async move {
                    let discovery = async {
                        let settings = background_service.inner.store.playback_settings()?;
                        let mut providers = vec![settings.preferred_streaming_source.clone()];
                        if settings.streaming_fallback_enabled {
                            providers.extend(settings.streaming_fallback_sources.iter().cloned());
                        }
                        let mut seen = HashSet::new();
                        providers.retain(|provider| seen.insert(provider.clone()));
                        burrata_providers::playback_sources::warm_album_crosswalk(
                            &background_service.inner.store,
                            &background_track,
                            &settings,
                        )
                        .await;
                        let warmed = warm_upcoming_playback_identity(
                            &background_service.inner.acquisition,
                            &background_service.inner.store,
                            &background_track,
                            &settings,
                            &providers,
                            discovery_cancel.clone(),
                            burrata_providers::playback_sources::PlaybackDeadline::after(
                                burrata_providers::playback_sources::NEXT_SOURCE_DISCOVERY_BUDGET,
                            ),
                            &background_trace,
                        )
                        .await?;
                        // Verify the next track while this one plays; the
                        // verified source persists and handoff replays it.
                        burrata_providers::playback_sources::pre_verify_next_source(
                            &background_service.inner.store,
                            &background_service.inner.acquisition,
                            &background_track,
                            discovery_cancel.clone(),
                            burrata_providers::playback_sources::PlaybackDeadline::after(
                                burrata_providers::playback_sources::NEXT_SOURCE_DISCOVERY_BUDGET,
                            ),
                        )
                        .await;
                        Ok::<usize, String>(warmed)
                    };
                    let result = tokio::select! {
                        biased;
                        _ = burrata_providers::playback_sources::wait_for_cancellation(background_owner_cancel) => {
                            discovery_stop_for_owner.send_replace(true);
                            Err("Cancelled".into())
                        },
                        result = discovery => result,
                    };
                    background_trace.event(
                        "next_preparation_discovery_end",
                        "other",
                        json!({
                            "preparationKind":"candidate_search_only",
                            "budgetMs":burrata_providers::playback_sources::NEXT_SOURCE_DISCOVERY_BUDGET.as_millis(),
                            "ok":result.is_ok(),"resultCount":result.ok(),
                        }),
                    );
                });
                trace.event(
                    "next_preparation_discovery_start",
                    "other",
                    json!({
                        "preparationKind":"candidate_search_only",
                        "budgetMs":burrata_providers::playback_sources::NEXT_SOURCE_DISCOVERY_BUDGET.as_millis(),
                    }),
                );
            }
            loop {
                let prepare_now = {
                    let state = service.inner.state.lock().unwrap();
                    if !preload_preparation_is_current(&state, &owner) {
                        span.finish(if *cancel.borrow() {
                            "cancelled"
                        } else {
                            "obsolete"
                        });
                        return;
                    }
                    state.manual_fade.is_some()
                        || state.duration <= 0.
                        || state.duration - state.position <= window_seconds
                };
                if prepare_now {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = burrata_providers::playback_sources::wait_for_cancellation(cancel.clone()) => {
                        span.finish("cancelled"); return;
                    },
                    changed = updates.changed() => {
                        if changed.is_err() { span.finish("updates_closed"); return; }
                    },
                }
            }
            // Stop background identity queries before starting expiring URL
            // resolution. The queue owner still controls the audio preload.
            if let Some(stop) = stop_discovery.take() {
                stop.send_replace(true);
            }
            trace.event("next_preparation_resolve_start", "other", json!({}));
            let preparation = {
                let state = service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let remaining = if state.duration.is_finite() && state.duration > state.position {
                    (state.duration - state.position).min(45.0).max(0.0)
                } else {
                    20.0
                };
                state
                    .manual_fade
                    .as_ref()
                    .filter(|request| request.entry == owner.entry)
                    .map_or_else(
                        || PreloadResolution::Scheduled {
                            handoff: tokio::time::Instant::now()
                                + Duration::from_secs_f64(remaining.max(0.05)),
                        },
                        |request| request.preparation,
                    )
            };
            let handoff = preparation.deadline();
            let automatic_source = candidate.is_none();
            let still_next = {
                let service = service.clone();
                let owner = owner.clone();
                Arc::new(move |id: &str| {
                    service
                        .inner
                        .state
                        .lock()
                        .is_ok_and(|state| may_ask_for_next(&state, &owner, id))
                })
            };
            let mut resolved = burrata_providers::playback_sources::resolve_for_preload_until(
                &service.inner.store,
                &service.inner.acquisition,
                &track,
                candidate.clone(),
                cancel.clone(),
                operation_id.clone(),
                preparation,
                still_next.clone(),
            )
            .await;
            // One position-triggered retry of a transient scheduled failure,
            // inside the original handoff deadline and owner.
            if let (Err(error), PreloadResolution::Scheduled { .. }) = (&resolved, preparation) {
                if preload_failure_is_transient(error) {
                    let retry =
                        wait_for_preload_retry(handoff, &mut updates, cancel.clone(), || {
                            let state = service.inner.state.lock().unwrap();
                            if !preload_preparation_is_current(&state, &owner)
                                || state.manual_fade.is_some()
                            {
                                return None;
                            }
                            Some(
                                (state.duration.is_finite() && state.duration > 0.)
                                    .then(|| state.duration - state.position),
                            )
                        })
                        .await;
                    if retry {
                        trace.event("next_preparation_retry", "other", json!({}));
                        resolved = burrata_providers::playback_sources::resolve_for_preload_until(
                            &service.inner.store,
                            &service.inner.acquisition,
                            &track,
                            candidate,
                            cancel.clone(),
                            format!("{operation_id}:retry"),
                            preparation,
                            still_next,
                        )
                        .await;
                    }
                }
            }
            if resolved.as_ref().is_ok_and(|source| {
                burrata_providers::album_fallback::section_range(source.candidate.as_ref(), None)
                    .is_some()
            }) {
                resolved = Err("A part of a full-album video starts when it is its turn".into());
            }
            let resolved_ok = resolved.is_ok();
            let failure_reason = resolved.as_ref().err().map(|error| {
                crate::failure_text::safe_failure_text(
                    error.lines().next().unwrap_or_default(),
                    160,
                )
            });
            trace.event(
                "next_preparation_resolve_end",
                "other",
                json!({"ok":resolved_ok}),
            );
            let (offset, end) = resolved.as_ref().map_or_else(
                |_| service.source_bounds(&track),
                |source| service.resolved_source_bounds(&track, &source.source.input),
            );
            let loudness_settings =
                crate::loudness_manager::load_settings(&service.inner.store).unwrap_or_default();
            // Never await codec probing under PlaybackService::state. Check the
            // preparation owner first, do the bounded probe outside the lock,
            // then revalidate through finish_preload_resolution before commit.
            let owner_current = {
                let state = service
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                preload_preparation_is_current(&state, &owner)
            };
            if owner_current
                && service.native_enabled()
                && loudness_settings.mode != crate::loudness::NormalizationMode::Off
                && offset == 0.0
                && end.is_none()
            {
                if let Ok(resolved_source) = resolved.as_mut() {
                    set_registered_native_opus_decode_policy(
                        &service.inner.store,
                        &mut resolved_source.source,
                        loudness_settings.mode,
                        crate::loudness::AudioRange {
                            start_seconds: offset,
                            end_seconds: end,
                        },
                    )
                    .await;
                }
            }
            let buffered_audio = match resolved.as_mut() {
                Ok(resolved) if owner_current && resolved.station.is_none() => {
                    service
                        .attach_buffered_audio(
                            owner.generation,
                            &track,
                            resolved.candidate.as_ref(),
                            &mut resolved.source,
                            burrata_providers::playback_sources::PlaybackDeadline::at(handoff),
                            cancel.clone(),
                        )
                        .await
                }
                _ => None,
            };
            let mut s = service.inner.state.lock().unwrap();
            let preparation_current = preload_preparation_is_current(&s, &owner);
            let Some(resolved) = finish_preload_resolution(&mut s, &owner, resolved) else {
                if preparation_current && !resolved_ok {
                    if let Some(info) = s.next_preparation.as_mut().filter(|info| {
                        info.entry == owner.entry && info.generation == owner.generation
                    }) {
                        info.status = "failed";
                        info.failure_reason = failure_reason.clone();
                    }
                }
                let fallback = (preparation_current && !resolved_ok)
                    .then(|| {
                        s.manual_fade
                            .as_ref()
                            .filter(|request| request.entry == owner.entry)
                            .map(|request| request.claimed.clone())
                    })
                    .flatten();
                drop(s);
                span.finish(if *cancel.borrow() {
                    "cancelled"
                } else if resolved_ok {
                    "obsolete"
                } else {
                    "failed"
                });
                if let Some(claimed) = fallback {
                    // An early failure should advance the existing hard-start
                    // path without waiting out the remainder of the soft window.
                    burrata_core::rt::spawn(async move {
                        service.fallback_manual_fade(&claimed).await;
                    });
                }
                return;
            };
            let queue_album_context = s
                .manual_fade
                .as_ref()
                .filter(|request| request.entry == owner.entry)
                .and_then(|request| request.replacement.as_ref())
                .map_or_else(
                    || s.loudness_queue_contexts.get(&owner.entry).cloned(),
                    |selection| selection.album_context.clone(),
                );
            let (loudness_plan, loudness_status) = if service.native_enabled() {
                let range = crate::loudness::AudioRange {
                    start_seconds: offset,
                    end_seconds: end,
                };
                let plan = match service.stream_loudness_plan(
                    &loudness_settings,
                    &track,
                    resolved.candidate.as_ref(),
                    &resolved.quality,
                    resolved.station.is_some(),
                    range,
                ) {
                    Some(plan) => plan,
                    None => service.resolved_native_loudness_plan(
                        &loudness_settings,
                        &resolved.source,
                        &track,
                        resolved.station.as_ref(),
                        Some(cancel.clone()),
                        range,
                        queue_album_context.clone(),
                        false,
                    ),
                };
                let pending = plan.pending_status();
                (plan, pending)
            } else {
                let status = crate::loudness_manager::LoudnessStatus::off();
                (
                    crate::loudness_manager::NativeNormalizationGainPlan::fixed(status.clone()),
                    status,
                )
            };
            let known_duration = track
                .playback_range
                .as_ref()
                .map(|range| range.end_time - range.start_time)
                .or(resolved.duration)
                .or(track.duration_seconds);
            let steady_http_stream = steady_http_stream(
                &resolved.source.input,
                resolved.station.is_some(),
                known_duration,
            );
            s.generation_counter += 1;
            let generation = s.generation_counter;
            service.inner.output.tap().lossless_only.set(
                generation,
                automatic_source && service.must_open_lossless(&track, &resolved),
            );
            if resolved.station.is_none() && offset == 0.0 && end.is_none() {
                service.inner.stream_loudness.begin_resolved(
                    service.inner.output.tap(),
                    generation,
                    &track,
                    resolved.candidate.as_ref(),
                    known_duration.unwrap_or(0.0),
                    &resolved.quality,
                );
                let server = crate::observed_analysis::server_identity(&resolved.quality);
                let source = resolved.candidate.as_ref().or(server.as_ref());
                service.inner.observed_analysis.begin_resolved(
                    service.inner.output.tap(),
                    generation,
                    &track,
                    source,
                    known_duration.unwrap_or(0.0),
                    offset,
                    &resolved.quality,
                );
                service.inner.observed_analysis.name_audio(
                    &service.inner.output.tap(),
                    generation,
                    &track,
                    source,
                    &resolved.quality,
                );
            }
            let opus_decoder_capability = active_opus_decoder_capability(&resolved.source);
            let crossfade_seconds =
                service
                    .inner
                    .store
                    .playback_settings()
                    .ok()
                    .and_then(|settings| {
                        let eligible = s.entries.get(s.index) != Some(&owner.entry)
                            && s.station.is_none()
                            && s.offset == 0.0
                            && s.end.is_none()
                            && s.quality["sourceKind"] != "approximateAlbumExcerpt"
                            && resolved.quality["sourceKind"] != "approximateAlbumExcerpt"
                            && s.track().is_some_and(|current| {
                                current.provider != "radio" && current.playback_range.is_none()
                            })
                            && track.provider != "radio"
                            && track.playback_range.is_none()
                            && resolved.station.is_none()
                            && offset == 0.0
                            && end.is_none();
                        if !eligible {
                            return None;
                        }
                        let natural = settings.crossfade_enabled
                            && s.repeat != "one"
                            && s.duration_verified
                            && s.duration.is_finite()
                            && s.duration > 0.0;
                        if natural {
                            Some(settings.crossfade_seconds)
                        } else {
                            // Reserve a mixer lane without starting a natural fade.
                            (settings.soft_next_enabled || settings.soft_track_selection_enabled)
                                .then_some(0)
                        }
                    });
            let source_info = json!({
                "provider": resolved.candidate.as_ref().map_or(track.provider.as_str(), |candidate| candidate.provider.as_str()),
                "id": resolved.candidate.as_ref().map_or(track.provider_id.as_str(), |candidate| candidate.id.as_str()),
            });
            if let Some(info) = s
                .next_preparation
                .as_mut()
                .filter(|info| info.entry == owner.entry && info.generation == owner.generation)
            {
                info.status = "ready";
                info.source = Some(source_info);
                info.ready_at_ms = Some(chrono::Utc::now().timestamp_millis());
            }
            let handoff = PreloadHandoff::default();
            s.preload = Some(Preloaded {
                handoff: handoff.clone(),
                buffered_audio,
                preparation_trace: Some(trace.clone()),
                generation,
                index: owner.index,
                entry: owner.entry,
                candidate: resolved.candidate,
                quality: resolved.quality,
                duration: resolved.duration,
                steady_http_stream,
                offset,
                end,
                loudness_status,
                loudness_album_context: queue_album_context,
                opus_decoder_capability,
                crossfade_seconds,
            });
            let queued = service
                .inner
                .output
                .send(OutputCommand::PreloadWithNormalizationPlan {
                    handoff,
                    generation: owner.generation,
                    next_generation: generation,
                    source: resolved.source,
                    position: offset,
                    end,
                    plan: loudness_plan,
                    crossfade_seconds,
                });
            if queued.is_ok() {
                if let (Some(request), Some(preload)) = (&s.manual_fade, &s.preload) {
                    request.start_fade(&service.inner.output, s.generation, preload);
                }
            } else {
                service
                    .inner
                    .observed_analysis
                    .cancel_generation(generation);
                service.inner.stream_loudness.cancel_generation(generation);
                if s.preload
                    .as_ref()
                    .is_some_and(|preload| preload.generation == generation)
                {
                    s.preload = None;
                }
                if let Some(info) = s.next_preparation.as_mut() {
                    info.status = "failed";
                    info.ready_at_ms = None;
                    info.failure_reason = Some("Audio output was unavailable".into());
                }
            }
            trace.event(
                "next_preparation_queued",
                "other",
                json!({"ok":queued.is_ok(),"generation":generation}),
            );
            span.finish(if queued.is_ok() {
                "queued"
            } else {
                "output_unavailable"
            });
        });
    }
    fn adopt_preload(&self, generation: u64) -> bool {
        let mut s = self.inner.state.lock().unwrap();
        if !s.preload.as_ref().is_some_and(|p| {
            p.generation == generation && preload_entry(&s, p.index) == Some(&p.entry)
        }) {
            return false;
        }
        let p = s.preload.take().unwrap();
        s.next_preparation = None;
        let manual = s
            .manual_fade
            .take()
            .filter(|request| request.entry == p.entry);
        let is_manual = manual.is_some();
        let explicit_source = manual
            .and_then(|request| request.activate(&mut s))
            .is_some();
        adopt_preloaded_opus_capability(&mut s, &p);
        if let Some(trace) = p.preparation_trace.as_ref() {
            trace.event(
                "next_preparation_adopted",
                "other",
                json!({"generation":generation}),
            );
        }
        s.preload_cancel = None;
        if let Some(cancel) = s.cancel.take() {
            let _ = cancel.send(true);
        }
        s.generation = generation;
        s.buffered_audio = p.buffered_audio;
        s.last_buffering = None;
        s.index = p.index;
        s.playback_startup_evidence = Default::default();
        s.position = 0.;
        s.offset = p.offset;
        s.end = p.end;
        let range_duration = s
            .track()
            .and_then(|t| t.playback_range.as_ref())
            .map(|r| r.end_time - r.start_time);
        s.duration_verified = range_duration.is_some();
        s.duration = range_duration.or(p.duration).unwrap_or(0.);
        let mut candidate = p.candidate;
        if let (Some(track), Some(candidate)) = (s.track(), candidate.as_mut()) {
            attach_search_chapters(track, candidate, p.duration);
        }
        let mut filled_candidate = None;
        if let Some(resolved) = candidate.as_ref() {
            let index = s.index;
            let now = chrono::Utc::now().to_rfc3339();
            if let Some(queued) = s.queue.get_mut(index) {
                if burrata_providers::youtube_autoplay_metadata::fill_track(queued, resolved, &now)
                {
                    filled_candidate = Some(resolved.clone());
                }
            }
            if filled_candidate.is_some() {
                s.queue_revision = s.queue_revision.wrapping_add(1);
            }
        }
        if let Some(queued) = s.queue.get(s.index) {
            if filled_candidate.is_none()
                && burrata_providers::youtube_enrichment::needs_enrichment(queued)
            {
                burrata_providers::youtube_enrichment_runner::request(&queued.id);
            }
        }
        s.candidate = candidate;
        s.explicit_source = explicit_source;
        s.bypass_failed_local = false;
        s.recovery_deadline = None;
        s.recovered_audio_since = None;
        s.quality = p.quality;
        s.loudness_status = p.loudness_status;
        let active_album_context = p.loudness_album_context;
        s.steady_http_stream = p.steady_http_stream;
        s.session = uuid::Uuid::new_v4().to_string();
        s.recorded = false;
        reset_failed_resume_diagnostics(&mut s);
        if !is_manual {
            begin_operation(&mut s, None, "transition", Instant::now(), None, None, None);
        }
        s.output_ready = true;
        s.revision += 1;
        drop(s);
        if let Ok(mut context) = self.inner.loudness_album_context.lock() {
            *context = active_album_context;
        }
        if let Some(filled) = filled_candidate {
            let store = self.inner.store.clone();
            burrata_core::rt::spawn_blocking(move || {
                burrata_providers::youtube_autoplay_metadata::update_saved_row(&store, &filled);
            });
        }
        true
    }
    /// Resolves the media server's cover for the playing Jellyfin/Subsonic
    /// track into a cached local file shown by the player, MPRIS and automation.
    fn resolve_server_artwork(&self, generation: u64) {
        let track_id = {
            let state = self.inner.state.lock().unwrap();
            if state.generation != generation {
                return;
            }
            let Some(track) = state.track().filter(|track| {
                matches!(track.provider.as_str(), "jellyfin" | "subsonic")
                    && track.artwork_url.as_deref().is_none_or(str::is_empty)
            }) else {
                return;
            };
            if state
                .server_artwork
                .as_ref()
                .is_some_and(|(id, _)| id == &track.id)
            {
                return;
            }
            track.id.clone()
        };
        let service = self.clone();
        burrata_core::rt::spawn(async move {
            let path = service
                .inner
                .host
                .server_track_artwork(track_id.clone())
                .await
                .ok()
                .flatten();
            let mut state = service.inner.state.lock().unwrap();
            if state.track().is_none_or(|track| track.id != track_id) {
                return;
            }
            let changed = path.is_some();
            state.server_artwork = Some((track_id, path));
            if changed {
                state.revision += 1;
                drop(state);
                service.publish();
            }
        });
    }
    fn cache_current_artwork(&self, generation: u64) {
        self.resolve_server_artwork(generation);
        let url = {
            let state = self.inner.state.lock().unwrap();
            if state.generation != generation {
                return;
            }
            let value = state.snapshot(self.native_enabled(), false);
            let Some(url) = value["track"]["artworkUrl"]
                .as_str()
                .filter(|u| u.starts_with("https://"))
            else {
                return;
            };
            if state
                .artwork_cache
                .as_ref()
                .is_some_and(|(cached, _)| cached == url)
            {
                return;
            }
            url.to_owned()
        };
        let service = self.clone();
        burrata_core::rt::spawn(async move {
            let Ok(path) = service.inner.host.cache_artwork(url.clone()).await else {
                return;
            };
            let mut state = service.inner.state.lock().unwrap();
            if state.generation != generation
                || state.snapshot(service.native_enabled(), false)["track"]["artworkUrl"].as_str()
                    != Some(url.as_str())
            {
                return;
            }
            state.artwork_cache = Some((url, path));
            state.revision += 1;
            drop(state);
            service.publish();
        });
    }
    fn record_started(&self) {
        let data = {
            let mut s = self.inner.state.lock().unwrap();
            if s.recorded
                || s.station.is_some()
                || s.track().is_some_and(directory_radio::temporary)
            {
                return;
            }
            s.recorded = true;
            self.observe_album_queue(&s);
            s.track().cloned().map(|mut track| {
                // The song counts as itself, whatever video it was a part of.
                let part = burrata_providers::album_fallback::take_section(&mut track);
                (
                    s.session.clone(),
                    track,
                    if part.is_some() {
                        Value::Null
                    } else {
                        s.chapter()
                    },
                    s.candidate.as_ref().map(|c| c.provider.clone()),
                )
            })
        };
        if let Some((session, track, chapter, provider)) = data {
            let store = self.inner.store.clone();
            let history = self.inner.history.clone();
            burrata_core::rt::spawn_blocking(move || {
                let _ = history.record_enriched(
                    &store,
                    &session,
                    provider.as_deref().unwrap_or(&track.provider),
                    &track,
                    if chapter.is_null() {
                        None
                    } else {
                        Some(chapter)
                    },
                );
            });
        }
    }
    fn persist(&self) {
        self.inner
            .persistence_requested
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
    fn persist_blocking(&self) {
        if self.inner.migration_pending.load(Ordering::Acquire) || !self.saved_queue_is_read() {
            return;
        }
        directory_radio::mark_unsaved(
            &self.inner.store,
            &mut self.inner.state.lock().unwrap_or_else(|e| e.into_inner()),
        );
        persist_playback_state(
            &self.inner.state,
            &self.inner.persistence,
            |queue, session| self.inner.store.save_playback_checkpoint(queue, session),
            || {},
        );
    }
    pub fn flush_checkpoint_for_exit(&self) {
        self.persist_blocking();
    }
    fn advance(&self, direction: i32, ended: bool) {
        if ended {
            let mut state = self.inner.state.lock().unwrap();
            if let Some(request) = state.manual_fade.take() {
                drop(state);
                self.start_manual_target(request);
                return;
            }
            if let Some(index) = take_pause_successor(&mut state) {
                self.cancel_locked(&mut state);
                if let Err(error) = hydrate_view_positions(&mut state, &self.inner.store, &[index])
                {
                    let generation = state.generation;
                    drop(state);
                    self.fail(generation, &error);
                    return;
                }
                select_paused_successor(&mut state, index);
                state.revision += 1;
                drop(state);
                self.publish();
                return;
            }
        }
        if ended {
            self.change(|s| {
                begin_operation(
                    s,
                    Some(&format!("native-{}", uuid::Uuid::new_v4())),
                    "transition",
                    Instant::now(),
                    None,
                    None,
                    None,
                )
            });
        }
        self.cancel();
        // Chosen and taken under one lock, so the row checked is the row selected.
        let mut state = self.inner.state.lock().unwrap();
        // A song that ended or failed moves on by itself; Next and Previous are someone's choice.
        let next = if ended {
            directory_radio::next_on_its_own(&state, state.index, true)
        } else {
            queue_next(
                state.queue.len(),
                state.index,
                &state.repeat,
                direction,
                false,
            )
        };
        let natural_queue_end =
            is_natural_queue_end(state.queue.len(), state.index, &state.repeat, ended)
                || ended && next.is_none();
        if let Some(index) = next {
            if burrata_store::storage::is_non_owner_call()
                && state.queue.get(index).is_some_and(|row| state.unsaved(row))
            {
                // The queue moved on its own since the command was checked.
                state.status = "idle".into();
                state.revision += 1;
                drop(state);
                self.publish();
                return;
            }
            if let Err(error) = hydrate_view_positions(&mut state, &self.inner.store, &[index]) {
                let generation = state.generation;
                drop(state);
                self.fail(generation, &error);
                return;
            }
            state.index = index;
            // Next and Previous are the owner asking; a song ending is not.
            if !ended && !burrata_store::storage::is_non_owner_call() {
                state.play_intent = state.entries.get(index).cloned();
            }
            state.recovery = 0;
            clear_current_source_failure(&mut state);
            state.revision += 1;
            drop(state);
            self.publish();
            self.start(None, 0., false);
        } else {
            drop(state);
            self.change(|s| finish_queue(s, natural_queue_end));
        }
    }
    fn radio_event(&self, event: RadioEvent) {
        let (generation, event_station, metadata, history, poll_failed) = match event {
            RadioEvent::Metadata {
                generation,
                station,
                metadata,
                history,
                poll_failed,
            } => (generation, station, metadata, history, poll_failed),
            RadioEvent::SongClock { generation, clock } => {
                let mut s = self.inner.state.lock().unwrap();
                if s.generation != generation {
                    return;
                }
                s.radio_lyrics = (generation, clock);
                s.revision += 1;
                drop(s);
                return self.publish();
            }
        };
        let mut s = self.inner.state.lock().unwrap();
        if s.generation != generation || s.station.is_none() {
            return;
        }
        let station = s.station.as_ref().unwrap_or(&event_station).clone();
        if station.id != event_station.id {
            return;
        }
        let session = s.session.clone();
        let occurrence_id = {
            let state: &mut State = &mut s;
            update_radio_queue_occurrence(
                &mut state.radio_queue_history,
                &mut state.radio_metadata_identity,
                &mut state.radio_occurrence_id,
                &session,
                &station,
                metadata.as_ref(),
            )
        };
        if !s.radio_now.is_null()
            && metadata
                .as_ref()
                .is_some_and(|m| matching_radio_metadata(&s.radio_now, m).is_none())
        {
            let slots = &self.inner.output.tap().radio_delay;
            if let Some(delay) = slots.get(generation) {
                delay.change.lock().unwrap().title_at = Some(s.position);
            } else if slots.undelayed_station(generation) {
                slots.live_beats(generation).title_changed();
            }
        }
        update_radio_display(
            &mut s,
            &station,
            metadata.as_ref(),
            occurrence_id.as_deref(),
            poll_failed,
            Instant::now(),
        );
        s.radio_history = history;
        s.revision += 1;
        let lookup = radio_song_artwork_lookup_target(&mut s);
        drop(s);
        self.publish();
        self.cache_current_artwork(generation);
        if let Some((occurrence, artist, title)) = lookup {
            let service = self.clone();
            burrata_core::rt::spawn(async move {
                let Some(url) = burrata_providers::song_artwork::lookup_song_artwork(
                    &service.inner.store,
                    &artist,
                    &title,
                )
                .await
                else {
                    return;
                };
                let applied = {
                    let mut state = service
                        .inner
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let applied = apply_looked_up_radio_artwork(
                        &mut state,
                        generation,
                        &occurrence,
                        &artist,
                        &title,
                        &url,
                    );
                    if applied {
                        state.revision += 1;
                    }
                    applied
                };
                if applied {
                    service.publish();
                    service.cache_current_artwork(generation);
                }
            });
        }
    }
    /// Service station polls must not replace a delayed title with a
    /// network-edge report or identify an excerpt fetched independently.
    pub fn delayed_radio_metadata(
        &self,
        station_id: &str,
    ) -> Option<burrata_providers::radio::RadioMetadata> {
        let state = self.inner.state.lock().unwrap();
        if state.station.as_ref()?.id != station_id
            || self
                .inner
                .output
                .tap()
                .radio_delay
                .seconds(state.generation)
                == 0
        {
            return None;
        }
        Some(burrata_providers::radio::RadioMetadata {
            station_read_failed: false,
            station_id: station_id.to_owned(),
            now_playing: serde_json::from_value(state.radio_now["metadata"].clone()).ok(),
            seconds_remaining: None,
            history: Vec::new(),
            history_available: false,
            note: "Delayed native playback".into(),
        })
    }

    pub async fn identify_radio(
        &self,
        station_id: &str,
    ) -> Result<burrata_providers::radio::RadioMetadata, String> {
        self.identify_radio_for(station_id, None).await
    }

    pub async fn poll_delayed_radio(
        &self,
        station_id: &str,
    ) -> Result<burrata_providers::radio::RadioMetadata, String> {
        self.identify_radio_inner(station_id, None, true).await
    }

    pub async fn identify_radio_for(
        &self,
        station_id: &str,
        caller_id: Option<String>,
    ) -> Result<burrata_providers::radio::RadioMetadata, String> {
        self.identify_radio_inner(station_id, caller_id, false)
            .await
    }

    async fn identify_radio_inner(
        &self,
        station_id: &str,
        caller_id: Option<String>,
        automatic: bool,
    ) -> Result<burrata_providers::radio::RadioMetadata, String> {
        if !automatic {
            burrata_providers::recognition_pause::set_pause_minutes(
                self.inner
                    .store
                    .playback_settings()?
                    .recognition_pause_minutes,
            );
        }
        let (generation, station, session) = {
            let state = self.inner.state.lock().unwrap();
            let station = state
                .station
                .clone()
                .filter(|s| {
                    s.id == station_id && !state.track().is_some_and(directory_radio::temporary)
                })
                .ok_or("This station is not playing")?;
            if state.status != "playing" {
                return Err("Play the station before identifying its audio".into());
            }
            (state.generation, station, state.session.clone())
        };
        let job = self.inner.playing_track_identifications.begin(caller_id)?;
        let request_id = job.id().to_owned();
        let cancelled = job.cancellation();
        let capture_cancelled = cancelled.clone();
        let path =
            std::env::temp_dir().join(format!("burrata-recognition-{}.wav", uuid::Uuid::new_v4()));
        let cleanup = Arc::new(TemporaryPcmFile(path.clone()));
        let capture_cleanup = cleanup.clone();
        let tap = self.inner.output.tap();
        let service = self.clone();
        let worker_station = station.clone();
        let updates = self.subscribe();
        let seek_serial = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .seek_serial;
        // The worker owns both guards even if the command caller disappears.
        // Its own deadline and source watcher keep detached work bounded.
        let worker = tokio::spawn(async move {
            let _job = job;
            let _cleanup = cleanup;
            let capture = move |seconds| {
                let path = path.clone();
                let tap = tap.clone();
                let cleanup = capture_cleanup.clone();
                let cancelled = capture_cancelled.clone();
                async move {
                    while tap.available_seconds(generation) < seconds {
                        if *cancelled.borrow() {
                            return Err("Audio identification was cancelled".into());
                        }
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    if *cancelled.borrow() {
                        return Err("Audio identification was cancelled".into());
                    }
                    burrata_core::rt::spawn_blocking(move || {
                        let _cleanup = cleanup;
                        tap.capture_wav(generation, &path, seconds)?;
                        Ok::<_, String>(path)
                    })
                    .await
                    .map_err(|error| error.to_string())?
                }
            };
            let work = async {
                if automatic {
                    let wanted =
                        || crate::playback_radio::recognition_allowed(&service.inner.store);
                    let (found, note) = burrata_providers::radio::recognize_played_samples_once(
                        &worker_station,
                        crate::pcm_tap::RECOGNITION_CAPTURE_WINDOWS[0],
                        cancelled.clone(),
                        &wanted,
                        capture,
                    )
                    .await?;
                    Ok((found.map(|item| item.metadata), note))
                } else {
                    burrata_providers::radio::recognize_played_samples_progressively_manual(
                        &worker_station,
                        cancelled.clone(),
                        capture,
                    )
                    .await
                }
            };
            let mut work = Box::pin(work);
            let mut invalidated = Box::pin(wait_for_native_radio_identification_invalidation(
                cancelled.clone(),
                updates,
                worker_station.id.clone(),
                generation,
                seek_serial,
            ));
            let terminal = tokio::select! {
                result = &mut work => return result,
                error = &mut invalidated => error,
                _ = tokio::time::sleep(Duration::from_secs(60)) => "Radio identification exceeded 60 seconds".into(),
            };
            service
                .inner
                .playing_track_identifications
                .cancel(&request_id);
            // Cancellation interrupts gate waits and kills/reaps SongRec before
            // the task-owned WAV/job guards can be released.
            let _ = work.await;
            Err(terminal)
        });
        let (metadata, note) = worker.await.map_err(|error| error.to_string())??;
        if !native_radio_identification_matches(
            &self.snapshot_without_queue(),
            &station.id,
            generation,
            seek_serial,
        ) || !*self.inner.audible.borrow()
        {
            return Err("Playback changed during identification".into());
        }
        let already_current = metadata.as_ref().is_some_and(|identified| {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.station.as_ref().is_some_and(|current| {
                current.id == station.id
                    && matching_radio_metadata(&state.radio_now, identified).is_some()
            })
        });
        let mut history = if already_current {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.radio_history.clone()
        } else {
            crate::playback_radio::history_for_station(
                &self.inner.history,
                &self.inner.store,
                &station,
            )
        };
        if let Some(metadata) = metadata.as_ref().filter(|_| !already_current) {
            let now = chrono::Utc::now().to_rfc3339();
            let airing = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .radio_occurrence_id
                .clone();
            let _ = self.inner.history.record_radio_occurrence(
                &self.inner.store,
                &session,
                &crate::playback_history::PlaybackHistory::manual_radio_occurrence_key(
                    &station.id,
                    metadata,
                    airing.as_deref(),
                ),
                &now,
                &station,
                metadata,
            );
            let track = crate::playback_history::radio_song_track(&station, metadata);
            history.insert(0,json!({"id":uuid::Uuid::new_v4().to_string(),"track":track.clone(),"playedAt":now,"stationName":station.name}));
        }
        burrata_providers::radio::record_played_radio_identification(
            &station.id,
            generation,
            metadata.as_ref(),
        );
        self.radio_event(RadioEvent::Metadata {
            generation,
            station: station.clone(),
            metadata: metadata.clone(),
            poll_failed: false,
            history,
        });
        Ok(burrata_providers::radio::RadioMetadata {
            station_read_failed: false,
            station_id: station.id,
            now_playing: metadata,
            seconds_remaining: None,
            history: vec![],
            history_available: false,
            note: note.unwrap_or_else(|| {
                "Identified from audio played by Burrata; catalog identity is unverified.".into()
            }),
        })
    }

    /// The detection key of the audio this engine plays now, when it is still `track_id` at this
    /// source generation and seek serial. Every host derives the key from the live source here, so
    /// a client that reads or enables detections addresses the same record the engine writes.
    pub async fn playing_detection_key(
        &self,
        track_id: &str,
        generation: u64,
        seek_serial: u64,
    ) -> Result<burrata_providers::playing_track_detections::DetectionResourceKey, String> {
        let (track, identity, asset_id) = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let track = state.track().ok_or("There is no current playback track")?;
            if track.id != track_id
                || state.generation != generation
                || state.seek_serial != seek_serial
            {
                return Err("Playback changed before track detection started".into());
            }
            let asset_id = (state.quality["sourceKind"].as_str() == Some("localAsset"))
                .then(|| state.quality["assetId"].as_str())
                .flatten()
                .map(str::to_owned);
            let identity =
                native_detection_source_identity(asset_id.as_deref(), state.candidate.as_ref());
            (track.clone(), identity, asset_id)
        };
        self.detection_resource_for(track, identity, asset_id)
            .await?
            .ok_or_else(|| "This audio has no stable source identity for detections".into())
    }

    async fn detection_resource_for(
        &self,
        track: Track,
        identity: Option<burrata_providers::playing_track_detections::SourceIdentity>,
        asset_id: Option<String>,
    ) -> Result<Option<burrata_providers::playing_track_detections::DetectionResourceKey>, String>
    {
        let store = self.inner.store.clone();
        tokio::task::spawn_blocking(move || {
            let verified_local_hash =
                if burrata_providers::playing_track_detections::requires_verified_local_hash(
                    &track,
                    identity.as_ref(),
                    asset_id.is_some(),
                ) {
                    asset_id
                        .as_deref()
                        .or(track.asset_id.as_deref())
                        .and_then(|asset_id| {
                            burrata_providers::playing_track_detections::verified_local_asset_hash(
                                store.as_ref(),
                                asset_id,
                            )
                        })
                } else {
                    None
                };
            burrata_providers::playing_track_detections::DetectionResourceKey::for_playback_source(
                &track,
                identity.as_ref(),
                verified_local_hash.as_deref(),
            )
        })
        .await
        .map_err(|error| error.to_string())
    }

    /// Identify the current pre-volume PCM without changing track metadata, queue,
    /// or radio history. Legacy automation callers receive a private request ID.
    pub async fn identify_playing_track(&self) -> Result<PlayingTrackIdentification, String> {
        self.identify_playing_track_for(None).await
    }

    /// Caller-scoped variant used by UI callers that support explicit cancel.
    pub async fn identify_playing_track_for(
        &self,
        caller_id: Option<String>,
    ) -> Result<PlayingTrackIdentification, String> {
        self.identify_playing_track_inner(caller_id, None).await
    }

    pub async fn identify_playing_track_for_owner(
        &self,
        caller_id: Option<String>,
        expected_track_id: &str,
        expected_generation: u64,
        expected_seek_serial: u64,
        expected_candidate: Option<(&str, &str)>,
    ) -> Result<PlayingTrackIdentification, String> {
        self.identify_playing_track_inner(
            caller_id,
            Some((
                expected_track_id,
                expected_generation,
                expected_seek_serial,
                expected_candidate,
            )),
        )
        .await
    }

    async fn identify_playing_track_inner(
        &self,
        caller_id: Option<String>,
        expected_owner: Option<(&str, u64, u64, Option<(&str, &str)>)>,
    ) -> Result<PlayingTrackIdentification, String> {
        if !self.native_enabled() {
            return Err("Native playback identification is unavailable".into());
        }
        let job = self.inner.playing_track_identifications.begin(caller_id)?;
        let cancelled = job.cancellation();
        let result_cancelled = cancelled.clone();
        let recognition_cancelled = cancelled.clone();
        // Track detection names the playback it asks for; a person just asks.
        let automatic = expected_owner.is_some();
        burrata_providers::recognition_pause::set_pause_minutes(
            self.inner
                .store
                .playback_settings()?
                .recognition_pause_minutes,
        );
        let request_id = job.id().to_owned();
        let (
            generation,
            track_id,
            entry_id,
            requested_track,
            active_candidate,
            seek_serial,
            chapter,
            capture_seconds,
            timing_anchor_eligible,
            active_local_asset_id,
        ) = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.status != "playing" {
                return Err("Play audio before identifying the current track".into());
            }
            let track = state.track().ok_or("There is no current playback track")?;
            if expected_owner.is_some_and(
                |(expected_track_id, generation, seek_serial, expected_candidate)| {
                    track.id != expected_track_id
                        || state.generation != generation
                        || state.seek_serial != seek_serial
                        || !same_detection_candidate_identity(
                            state.candidate.as_ref(),
                            expected_candidate,
                        )
                },
            ) {
                return Err("Playback changed before identification started".into());
            }
            let chapter = state.chapter();
            let capture_seconds = native_identification_capture_seconds(
                track.playback_range.is_some(),
                chapter["startSeconds"].as_f64(),
                state.position,
            )?;
            let timing_anchor_eligible = track.playback_range.is_none() && chapter.is_null();
            let active_local_asset_id = (state.quality["sourceKind"].as_str()
                == Some("localAsset"))
            .then(|| state.quality["assetId"].as_str())
            .flatten()
            .map(str::to_owned);
            (
                state.generation,
                track.id.clone(),
                state.entries.get(state.index).cloned().unwrap_or_default(),
                track.clone(),
                state.candidate.clone(),
                state.seek_serial,
                chapter,
                capture_seconds,
                timing_anchor_eligible,
                active_local_asset_id,
            )
        };
        let station = RadioStation {
            // This is intentionally unique per request. Native current-track
            // identification must not reuse radio station cooldowns/results,
            // since one DJ/concert queue item may contain many recordings.
            id: format!("playing:{}", job.id()),
            name: "Currently playing audio".into(),
            stream_url: String::new(),
            source_url: String::new(),
            provider: Some("playback_pcm".into()),
            country: None,
            tags: None,
            homepage_url: None,
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: true,
        };
        let active_source_identity = native_detection_source_identity(
            active_local_asset_id.as_deref(),
            active_candidate.as_ref(),
        );
        let detection_resource = self
            .detection_resource_for(
                requested_track.clone(),
                active_source_identity.clone(),
                active_local_asset_id.clone(),
            )
            .await?;
        let path =
            std::env::temp_dir().join(format!("burrata-recognition-{}.wav", uuid::Uuid::new_v4()));
        let cleanup = Arc::new(TemporaryPcmFile(path.clone()));
        let recognition_cleanup = cleanup.clone();
        let capture_path = path.clone();
        let tap = self.inner.output.tap();
        let recognition = async move {
            // Try short fingerprints first; only a clean no-match warrants a
            // larger excerpt. SongRec calls remain serial and share its gate.
            let mut last_attempt = None;
            let capture_started = std::time::Instant::now();
            let paused = burrata_providers::recognition_pause::automatic_pause().is_some();
            for (index, seconds) in crate::pcm_tap::RECOGNITION_CAPTURE_WINDOWS
                .into_iter()
                .enumerate()
            {
                if index > 0
                    && (paused || burrata_providers::recognition_pause::automatic_pause().is_some())
                {
                    break;
                }
                loop {
                    if *recognition_cancelled.borrow() {
                        return Err("Audio identification was cancelled".into());
                    }
                    let spaced = last_attempt.is_none_or(|at: std::time::Instant| {
                        at.elapsed() >= Duration::from_secs(10)
                    });
                    if tap.available_seconds(generation) >= seconds
                        && seconds <= capture_seconds + capture_started.elapsed().as_secs_f64()
                        && spaced
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let capture_cleanup = recognition_cleanup.clone();
                let capture_path = capture_path.clone();
                let tap = tap.clone();
                let capture = burrata_core::rt::spawn_blocking(move || {
                    let _cleanup = capture_cleanup;
                    let timing = tap.capture_wav_with_timing(generation, &capture_path, seconds)?;
                    Ok::<_, String>((capture_path, timing))
                })
                .await
                .map_err(|error| error.to_string())??;
                if *recognition_cancelled.borrow() {
                    return Err("Audio identification was cancelled".into());
                }
                last_attempt = Some(std::time::Instant::now());
                let (capture, timing) = capture;
                let identified =
                    burrata_providers::radio::recognize_captured_sample_with_offset_cancellable(
                        &station,
                        &capture,
                        recognition_cancelled.clone(),
                        automatic || index > 0,
                    )
                    .await?;
                if identified.is_some() {
                    return Ok(identified.map(|identified| (identified, timing)));
                }
            }
            Ok(None)
        };
        let updates = self.subscribe();
        if !native_identification_matches(
            &self.snapshot_without_queue(),
            &track_id,
            &entry_id,
            generation,
            seek_serial,
            &chapter,
        ) {
            return Err("Playback changed before identification started".into());
        }
        let mut invalidated = Box::pin(wait_for_native_identification_invalidation(
            cancelled,
            updates,
            track_id.clone(),
            entry_id.clone(),
            generation,
            seek_serial,
            chapter.clone(),
        ));
        // The worker owns the registry guard and temporary WAV until its
        // capture/recognizer cleanup completes. If this command caller goes
        // away, the request remains visible to explicit cancellation and
        // application shutdown rather than orphaning an untracked child.
        let mut recognition = tokio::spawn(async move {
            let _job = job;
            let _cleanup = cleanup;
            recognition.await
        });
        enum RecognitionOutcome {
            Complete(
                Result<
                    Option<(
                        burrata_providers::radio::SongRecRecognition,
                        crate::pcm_tap::PcmCaptureTiming,
                    )>,
                    String,
                >,
            ),
            Invalidated(String),
            TimedOut,
        }
        let outcome = tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(60), &mut recognition) => {
                match result {
                    Ok(Ok(result)) => RecognitionOutcome::Complete(result),
                    Ok(Err(error)) => RecognitionOutcome::Complete(Err(error.to_string())),
                    Err(_) => RecognitionOutcome::TimedOut,
                }
            }
            error = &mut invalidated => RecognitionOutcome::Invalidated(error),
        };
        let recognized = match outcome {
            RecognitionOutcome::Complete(result) => result?,
            RecognitionOutcome::Invalidated(error) => {
                self.inner.playing_track_identifications.cancel(&request_id);
                // SongRec cancellation kills and reaps its child before the
                // helper returns. Keep the task detached if this defensive
                // bound expires so its registry guard still tracks cleanup.
                let _ = tokio::time::timeout(Duration::from_secs(3), &mut recognition).await;
                return Err(error);
            }
            RecognitionOutcome::TimedOut => {
                self.inner.playing_track_identifications.cancel(&request_id);
                let _ = tokio::time::timeout(Duration::from_secs(3), &mut recognition).await;
                return Err("Track identification exceeded 60 seconds".into());
            }
        };
        if *result_cancelled.borrow()
            || !native_identification_matches(
                &self.snapshot_without_queue(),
                &track_id,
                &entry_id,
                generation,
                seek_serial,
                &chapter,
            )
        {
            return Err("Playback changed during identification".into());
        }
        let (recognized, capture_timing) = recognized.unzip();
        let title = recognized
            .as_ref()
            .map(|result| result.metadata.title.clone());
        let artwork_url = recognized
            .as_ref()
            .and_then(|result| result.metadata.artwork_url.clone());
        let artist = recognized
            .as_ref()
            .map(|result| result.metadata.artist.clone());
        let timing_identity_matches = recognized.as_ref().is_some_and(|result| {
            crate::recording_timing_identity::recognition_matches_timing_identity(
                self.inner.store.as_ref(),
                &requested_track,
                &result.metadata.title,
                &result.metadata.artist,
            )
        });
        let timing_anchor = recognized
            .as_ref()
            .and_then(|result| result.match_offset_seconds)
            .zip(capture_timing.and_then(|timing| timing.start_position_seconds))
            .filter(|_| timing_anchor_eligible && timing_identity_matches)
            .map(
                |(shazam_match_offset_seconds, captured_audio_start_position_seconds)| {
                    RecognitionTimingAnchor {
                        shazam_match_offset_seconds,
                        captured_audio_start_position_seconds,
                        captured_audio_duration_seconds: capture_timing
                            .map(|timing| timing.duration_seconds)
                            .unwrap_or_default(),
                        source_generation: generation,
                        seek_serial,
                        track_id: track_id.clone(),
                        entry_id: entry_id.clone(),
                    }
                },
            );
        // The detection cache is keyed to the source resource, so every
        // observation must use source-absolute time even when this queue item
        // is an explicit range whose PCM tap clock starts at zero.
        let range_offset = requested_track
            .playback_range
            .as_ref()
            .map_or(0.0, |range| range.start_time);
        let captured_audio_interval = capture_timing.and_then(|timing| {
            timing.start_position_seconds.and_then(|start| {
                source_absolute_detection_interval(start, timing.duration_seconds, range_offset)
            })
        });
        if let (Some(resource), Some(metadata), Some((start, duration))) = (
            detection_resource.as_ref(),
            recognized.as_ref().map(|result| &result.metadata),
            captured_audio_interval,
        ) {
            // The same owner fence used for the returned identification also
            // protects this optional cache write. Disabled resources are no-op.
            let candidate_still_current = {
                let state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                state.generation == generation
                    && same_detection_candidate(state.candidate.as_ref(), active_candidate.as_ref())
            };
            if candidate_still_current
                && native_identification_matches(
                    &self.snapshot_without_queue(),
                    &track_id,
                    &entry_id,
                    generation,
                    seek_serial,
                    &chapter,
                )
            {
                let _ = burrata_providers::playing_track_detections::record_if_enabled(
                    self.inner.store.as_ref(),
                    resource,
                    metadata,
                    Some(&track_id),
                    start,
                    duration,
                );
            }
        }
        let note = if title.is_some() {
            "SongRec identified the current audio; catalog identity is unverified.".into()
        } else {
            "SongRec did not identify a track in this audio excerpt.".into()
        };
        Ok(PlayingTrackIdentification {
            track_id,
            title,
            artist,
            artwork_url,
            note,
            timing_anchor,
            detection_metadata: recognized.map(|result| result.metadata),
            captured_audio_interval,
            detection_source_identity: active_source_identity,
            detection_source_epoch: None,
        })
    }

    pub fn cancel_playing_track_identification(&self, caller_id: &str) -> bool {
        self.inner.playing_track_identifications.cancel(caller_id)
    }

    /// Stop admitting new native identification work and give active jobs time
    /// to reap any SongRec child and remove temporary PCM files before exit.
    pub async fn shutdown_identification_for_exit(&self) -> Result<(), String> {
        let mut drained = self
            .inner
            .playing_track_identifications
            .close_and_cancel_all();
        let wait = async {
            loop {
                if *drained.borrow_and_update() == 0 {
                    return Ok(());
                }
                drained
                    .changed()
                    .await
                    .map_err(|_| "Identification shutdown state was lost".to_owned())?;
            }
        };
        tokio::time::timeout(Duration::from_secs(4), wait)
            .await
            .map_err(|_| {
                "Timed out waiting for audio identification cleanup during shutdown".to_owned()
            })?
    }

    pub async fn execute_ids(
        &self,
        action: &str,
        track_ids: Vec<String>,
        mode: Option<String>,
        position: Option<f64>,
        volume: Option<f64>,
    ) -> Result<Value, String> {
        let tracks = if matches!(action, "play" | "queue") && !track_ids.is_empty() {
            if track_ids.len() > 500 {
                return Err("At most 500 tracks can be requested".into());
            }
            Some(
                track_ids
                    .iter()
                    .map(|id| {
                        self.inner
                            .store
                            .get_track(id)?
                            .ok_or_else(|| missing_track_error(id))
                    })
                    .collect::<Result<Vec<_>, String>>()?,
            )
        } else {
            None
        };
        self.execute_resolved(action, tracks, mode, position, volume)
            .await
    }

    /// Queue resolved tracks with an explicit origin: "userQueued" additions
    /// go to Next up ("append" after its last track, "next" before its
    /// first); "context" additions continue the current context.
    pub async fn queue_tracks(
        &self,
        tracks: Vec<Track>,
        mode: &str,
        origin: &str,
    ) -> Result<Value, String> {
        if tracks.is_empty() || tracks.len() > 500 {
            return Err("Queue one to 500 tracks".into());
        }
        if !matches!(origin, "userQueued" | "context") {
            return Err("Unknown queue origin".into());
        }
        let mut receipt = self
            .execute(json!({"action":"queue","tracks":tracks,"mode":mode,"origin":origin}))
            .await?;
        let mut page = self.snapshot_page(0, 50);
        page["queuedEntryIds"] = receipt["queuedEntryIds"].take();
        Ok(page)
    }

    /// Undo a queue replacement with the snapshot's `queueUndo.token`.
    pub async fn restore_queue(&self, token: &str) -> Result<Value, String> {
        self.execute(json!({"action":"restore_queue","token":token}))
            .await?;
        Ok(self.snapshot_page(0, 50))
    }

    /// Save the whole queue (including non-library entries) for later restore.
    pub fn snapshot_queue(&self) -> Result<Value, String> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        directory_radio::mark_unsaved(&self.inner.store, &mut state);
        take_queue_snapshot(&mut state)
    }

    /// Replace the queue with a saved snapshot; the replaced queue gets a
    /// normal `queueUndo`. `resume` overrides the snapshot's paused state.
    pub async fn restore_queue_snapshot(
        &self,
        snapshot_id: &str,
        resume: Option<bool>,
    ) -> Result<Value, String> {
        self.execute(
            json!({"action":"restore_queue_snapshot","snapshotId":snapshot_id,"resume":resume}),
        )
        .await?;
        Ok(self.snapshot_page(0, 50))
    }

    /// Same as `execute_ids`, for callers that already resolved the track
    /// rows (for example exact remote catalog tracks that are not saved
    /// locally, the way the UI plays Spotify artist and album pages).
    pub async fn execute_resolved(
        &self,
        action: &str,
        tracks: Option<Vec<Track>>,
        mode: Option<String>,
        position: Option<f64>,
        volume: Option<f64>,
    ) -> Result<Value, String> {
        let command = match (action, tracks) {
            ("play" | "queue", Some(tracks)) if !tracks.is_empty() => {
                if tracks.len() > 500 {
                    return Err("At most 500 tracks can be requested".into());
                }
                json!({"action":if action=="play"{"play"}else{"queue"},"tracks":tracks,"mode":mode.unwrap_or_else(||"append".into()),"index":0})
            }
            (action, _) => match action {
                "resume" | "play" => json!({"action":"resume"}),
                "pause" => json!({"action":action,"fade":mode.as_deref()==Some("fade")}),
                "stop" | "next" | "previous" => json!({"action":action}),
                "seek" => json!({"action":"seek","position":position.ok_or("Position missing")?}),
                "volume" => json!({"action":"volume","volume":volume.ok_or("Volume missing")?}),
                "shuffle" => json!({"action":"shuffle","enabled":mode.as_deref()==Some("true")}),
                "repeat" => json!({"action":"repeat","mode":mode.unwrap_or_else(||"off".into())}),
                "openUri" => {
                    let raw = mode.ok_or("Source URL missing")?;
                    burrata_providers::acquisition::validate_source_url(&raw, "direct")?;
                    let track = Track {
                        id: format!("uri:{}", uuid::Uuid::new_v4()),
                        provider: if raw.contains("soundcloud.com") {
                            "soundcloud".into()
                        } else {
                            "youtube".into()
                        },
                        source_url: raw.clone(),
                        title: raw,
                        ..Default::default()
                    };
                    json!({"action":"play","tracks":[track],"index":0})
                }
                _ => return Err("Unsupported playback action".into()),
            },
        };
        let should_wait = matches!(action, "play" | "resume" | "next" | "previous" | "openUri");
        let snapshot = self.execute(command).await?;
        if !should_wait {
            return Ok(self.snapshot_page(0, 50));
        }
        let await_receipt = async {
            let started = wait_for_automation_start(self.subscribe(), snapshot).await?;
            // A replacement may have started since the watcher observed first
            // audio. Validate ownership and capture the page from the same
            // locked state, outside the time spent waiting for audio.
            let _command = self.inner.commands.lock().await;
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.automation_start_receipt(self.native_enabled(), &started)
        };
        match tokio::time::timeout(Duration::from_secs(45), await_receipt).await {
            Ok(result) => result,
            Err(_) => Err("Playback timed out".into()),
        }
    }
}
fn positive(value: Option<&Value>, default: f64) -> Result<f64, String> {
    let value = match value {
        None => default,
        Some(value) => value
            .as_f64()
            .ok_or_else(|| "Playback value must be finite and nonnegative".to_owned())?,
    };
    if !value.is_finite() || value < 0. {
        return Err("Playback value must be finite and nonnegative".into());
    }
    Ok(value)
}
/// A seek far enough beyond the (possibly estimated) duration that no
/// estimate error explains it: at least 30 s and 10% past the end.
fn seek_clearly_past_end(duration: f64, position: f64) -> bool {
    duration > 0. && position > duration + 30_f64.max(duration * 0.1)
}
fn playback_position_value(value: Option<&Value>, default: f64) -> Result<f64, String> {
    let seconds = positive(value, default)?;
    burrata_core::playback_policy::position_duration(seconds)?;
    Ok(seconds)
}
fn radio_now_playing_snapshot_value(
    station: &burrata_providers::radio::RadioStation,
    metadata: &burrata_providers::radio::RadioTrackMetadata,
) -> Value {
    let track = crate::playback_history::radio_song_track(station, metadata);
    let id = track.id.clone();
    json!({
        "id": id,
        "track": track,
        "title": metadata.title,
        "artist": metadata.artist,
        "stationName": station.name,
        "metadata": metadata,
    })
}
fn update_radio_queue_occurrence(
    queue_history: &mut Vec<Value>,
    current_identity: &mut Option<burrata_providers::radio::RadioTrackMetadata>,
    current_occurrence_id: &mut Option<String>,
    session_id: &str,
    station: &RadioStation,
    metadata: Option<&burrata_providers::radio::RadioTrackMetadata>,
) -> Option<String> {
    let Some(metadata) = metadata.filter(|item| !item.title.trim().is_empty()) else {
        return current_occurrence_id.clone();
    };
    if current_identity
        .as_ref()
        .is_some_and(|old| burrata_providers::radio::same_radio_airing(old, metadata))
    {
        if metadata.identifiers.is_some() {
            *current_identity = Some(metadata.clone());
        }
        return current_occurrence_id.clone();
    }

    let occurrence_id = format!("radio-occurrence:{}", uuid::Uuid::new_v4());
    let played_at = chrono::Utc::now().to_rfc3339();
    queue_history.insert(
        0,
        json!({
            "id": occurrence_id,
            "occurrenceId": occurrence_id,
            "sessionId": session_id,
            "stationId": station.id,
            "track": crate::playback_history::radio_song_track(station, metadata),
            "playedAt": played_at,
            "stationName": station.name,
        }),
    );
    queue_history.truncate(100);
    *current_identity = Some(metadata.clone());
    *current_occurrence_id = Some(occurrence_id.clone());
    Some(occurrence_id)
}
fn clear_radio_display(state: &mut State) {
    state.radio_now = Value::Null;
    state.radio_hidden = Value::Null;
    state.radio_last_report = None;
    state.radio_art_lookup = None;
}

// Bridge one failed 30-second poll. After that keep just the last airing
// off-screen so a confirmed repeat can recover its enrichment.
fn update_radio_display(
    state: &mut State,
    station: &RadioStation,
    metadata: Option<&burrata_providers::radio::RadioTrackMetadata>,
    occurrence: Option<&str>,
    poll_failed: bool,
    now: Instant,
) {
    if let Some(song) = metadata {
        let previous = if state.radio_now.is_null() {
            &state.radio_hidden
        } else {
            &state.radio_now
        };
        state.radio_now = radio_now_for_event(previous, station, song, occurrence);
        state.radio_hidden = Value::Null;
        state.radio_last_report = Some(now);
    } else if !poll_failed {
        clear_radio_display(state);
    } else if !state.radio_now.is_null()
        && state
            .radio_last_report
            .is_none_or(|last| now.duration_since(last) > Duration::from_secs(45))
    {
        state.radio_hidden = state.radio_now.take();
    }
}

fn radio_name(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Starts at most one cover lookup per song occurrence, only for generic
/// stations (Radio Paradise supplies its own covers) whose song has no cover.
fn radio_song_artwork_lookup_target(state: &mut State) -> Option<(String, String, String)> {
    let station = state.station.as_ref()?;
    if station.provider.as_deref() == Some("radio_paradise") {
        return None;
    }
    let now = &state.radio_now;
    if now["metadata"]["artworkUrl"]
        .as_str()
        .is_some_and(|u| !u.trim().is_empty())
    {
        return None;
    }
    let occurrence = now["occurrenceId"].as_str()?.to_owned();
    let (artist, title) = (
        now["artist"].as_str()?.trim(),
        now["title"].as_str()?.trim(),
    );
    if artist.is_empty()
        || title.is_empty()
        || state.radio_art_lookup.as_deref() == Some(&occurrence)
    {
        return None;
    }
    let target = (occurrence.clone(), artist.to_owned(), title.to_owned());
    state.radio_art_lookup = Some(occurrence);
    Some(target)
}
/// Merges a looked-up cover into the current radio song, but only while it is
/// still the same playback, occurrence and song, and still has no cover.
fn apply_looked_up_radio_artwork(
    state: &mut State,
    generation: u64,
    occurrence: &str,
    artist: &str,
    title: &str,
    url: &str,
) -> bool {
    let Some(station) = state.station.clone() else {
        return false;
    };
    let current = if state.radio_now.is_null() {
        &mut state.radio_hidden
    } else {
        &mut state.radio_now
    };
    if state.generation != generation
        || !url.starts_with("https://")
        || current["occurrenceId"].as_str() != Some(occurrence)
        || current["artist"].as_str().map(radio_name) != Some(radio_name(artist))
        || current["title"].as_str().map(radio_name) != Some(radio_name(title))
    {
        return false;
    }
    let Ok(mut metadata) = serde_json::from_value::<burrata_providers::radio::RadioTrackMetadata>(
        current["metadata"].clone(),
    ) else {
        return false;
    };
    if metadata
        .artwork_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty())
    {
        return false;
    }
    metadata.artwork_url = Some(url.to_owned());
    let mut now = radio_now_playing_snapshot_value(&station, &metadata);
    now["occurrenceId"] = json!(occurrence);
    *current = now;
    !state.radio_now.is_null()
}
/// Build the next `radio_now`. A repeated station event for the song that is
/// already showing must not discard richer data (cover, album, identifiers)
/// learned from recognition or a lookup; a different song starts fresh.
fn radio_now_for_event(
    previous: &Value,
    station: &burrata_providers::radio::RadioStation,
    metadata: &burrata_providers::radio::RadioTrackMetadata,
    occurrence_id: Option<&str>,
) -> Value {
    let merged = if previous["occurrenceId"].as_str() == occurrence_id {
        matching_radio_metadata(previous, metadata)
            .map(|prev| merge_same_song_metadata(&prev, metadata))
    } else {
        None
    };
    let mut now = radio_now_playing_snapshot_value(station, merged.as_ref().unwrap_or(metadata));
    now["occurrenceId"] = occurrence_id.map_or(Value::Null, |id| Value::String(id.to_owned()));
    now
}
fn merge_same_song_metadata(
    prev: &burrata_providers::radio::RadioTrackMetadata,
    new: &burrata_providers::radio::RadioTrackMetadata,
) -> burrata_providers::radio::RadioTrackMetadata {
    let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
    let mut merged = new.clone();
    merged.artist.clone_from(&prev.artist);
    merged.title.clone_from(&prev.title);
    let mut inherited = false;
    if !blank(&prev.artwork_url) && merged.artwork_url != prev.artwork_url {
        merged.artwork_url = prev.artwork_url.clone();
        inherited = true;
    }
    if blank(&merged.album) && !blank(&prev.album) {
        merged.album = prev.album.clone();
        inherited = true;
    }
    if blank(&merged.year) && !blank(&prev.year) {
        merged.year = prev.year.clone();
        inherited = true;
    }
    if merged.identifiers.is_none() && prev.identifiers.is_some() {
        merged.identifiers = prev.identifiers.clone();
        inherited = true;
    }
    if inherited {
        // The kept fields describe the earlier (richer) observation.
        merged.metadata_confidence = prev.metadata_confidence.clone();
        merged.observed_at = prev.observed_at.clone().or(merged.observed_at);
        if merged.source_url.is_empty() {
            merged.source_url = prev.source_url.clone();
        }
    }
    merged
}
fn matching_radio_metadata(
    current: &Value,
    identified: &burrata_providers::radio::RadioTrackMetadata,
) -> Option<burrata_providers::radio::RadioTrackMetadata> {
    serde_json::from_value::<burrata_providers::radio::RadioTrackMetadata>(
        current["metadata"].clone(),
    )
    .ok()
    .filter(|shown| {
        shown.station_id == identified.station_id
            && burrata_providers::radio::same_radio_airing(shown, identified)
    })
}
fn native_identification_matches(
    snapshot: &Value,
    track_id: &str,
    entry_id: &str,
    generation: u64,
    seek_serial: u64,
    chapter: &Value,
) -> bool {
    snapshot["status"].as_str() == Some("playing")
        && snapshot["trackId"].as_str() == Some(track_id)
        && snapshot["entryId"].as_str() == Some(entry_id)
        && snapshot["generation"].as_u64() == Some(generation)
        && snapshot["seekSerial"].as_u64() == Some(seek_serial)
        && snapshot["chapter"] == *chapter
}

fn same_detection_candidate(current: Option<&Candidate>, expected: Option<&Candidate>) -> bool {
    match (current, expected) {
        (Some(current), Some(expected)) => {
            current.provider == expected.provider && current.id == expected.id
        }
        (None, None) => true,
        _ => false,
    }
}

fn native_detection_source_identity(
    active_local_asset_id: Option<&str>,
    candidate: Option<&Candidate>,
) -> Option<burrata_providers::playing_track_detections::SourceIdentity> {
    if let Some(asset_id) = active_local_asset_id {
        return burrata_providers::playing_track_detections::SourceIdentity::new("local", asset_id);
    }
    candidate.and_then(|candidate| {
        burrata_providers::playing_track_detections::SourceIdentity::new(
            &candidate.provider,
            &candidate.id,
        )
        .map(|identity| identity.with_duration_seconds(candidate.duration_seconds))
    })
}

fn same_detection_candidate_identity(
    current: Option<&Candidate>,
    expected: Option<(&str, &str)>,
) -> bool {
    match (current, expected) {
        (Some(current), Some((provider, id))) => current.provider == provider && current.id == id,
        (None, None) => true,
        _ => false,
    }
}

/// Choose the largest safe excerpt supported by the tap. For ordinary tracks,
/// chapter elapsed time comes from the playback snapshot and may trail the live
/// PCM edge slightly; this bounds the requested excerpt but is not a sample-
/// exact chapter boundary guarantee. Explicit playback ranges remain tied to
/// their generation and use the full tap window.
fn native_identification_capture_seconds(
    has_explicit_playback_range: bool,
    natural_chapter_start_seconds: Option<f64>,
    playback_position_seconds: f64,
) -> Result<f64, String> {
    const MIN_CAPTURE_SECONDS: f64 = 3.0;
    const MAX_CAPTURE_SECONDS: f64 = 12.0;
    if has_explicit_playback_range {
        return Ok(MAX_CAPTURE_SECONDS);
    }
    let Some(start) = natural_chapter_start_seconds else {
        return Ok(MAX_CAPTURE_SECONDS);
    };
    let elapsed = (playback_position_seconds - start).max(0.0);
    if elapsed < MIN_CAPTURE_SECONDS {
        return Err(
            "This chapter is too short to identify yet; wait until at least three seconds have played".into(),
        );
    }
    Ok(elapsed.min(MAX_CAPTURE_SECONDS))
}

fn source_absolute_detection_interval(
    start: f64,
    duration: f64,
    range_offset: f64,
) -> Option<(f64, f64)> {
    let absolute_start = start + range_offset;
    (start.is_finite()
        && start >= 0.0
        && duration.is_finite()
        && duration > 0.0
        && range_offset.is_finite()
        && range_offset >= 0.0
        && absolute_start.is_finite())
    .then_some((absolute_start, duration))
}

fn native_radio_identification_matches(
    snapshot: &Value,
    station_id: &str,
    generation: u64,
    seek_serial: u64,
) -> bool {
    snapshot["status"].as_str() == Some("playing")
        && snapshot["generation"].as_u64() == Some(generation)
        && snapshot["seekSerial"].as_u64() == Some(seek_serial)
        && snapshot["trackId"].as_str() == Some(format!("radio:{station_id}").as_str())
}

async fn wait_for_native_radio_identification_invalidation(
    mut cancelled: watch::Receiver<bool>,
    mut updates: watch::Receiver<Value>,
    station_id: String,
    generation: u64,
    seek_serial: u64,
) -> String {
    loop {
        if *cancelled.borrow() {
            return "Audio identification was cancelled".into();
        }
        if !native_radio_identification_matches(
            &updates.borrow_and_update(),
            &station_id,
            generation,
            seek_serial,
        ) {
            return "Playback changed during identification".into();
        }
        tokio::select! {
            changed = cancelled.changed() => {
                if changed.is_err() { std::future::pending::<()>().await; }
            }
            changed = updates.changed() => {
                if changed.is_err() { return "Playback changed during identification".into(); }
            }
        }
    }
}

async fn wait_for_native_identification_invalidation(
    mut cancelled: watch::Receiver<bool>,
    mut updates: watch::Receiver<Value>,
    track_id: String,
    entry_id: String,
    generation: u64,
    seek_serial: u64,
    chapter: Value,
) -> String {
    let mut cancellation_open = true;
    loop {
        tokio::select! {
            changed = cancelled.changed(), if cancellation_open => {
                if *cancelled.borrow() {
                    return "Audio identification was cancelled".into();
                }
                // The recognition worker owns the registry job. Successful
                // completion drops its sender before the JoinHandle is selected.
                // False closure is completion, not an explicit cancellation.
                if changed.is_err() {
                    cancellation_open = false;
                }
            }
            changed = updates.changed() => {
                if changed.is_err()
                    || !native_identification_matches(
                        &updates.borrow_and_update(),
                        &track_id,
                        &entry_id,
                        generation,
                        seek_serial,
                        &chapter,
                    )
                {
                    return "Playback changed during identification".into();
                }
            }
        }
    }
}

struct TemporaryPcmFile(std::path::PathBuf);
impl Drop for TemporaryPcmFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn clean_error(raw: &str) -> String {
    safe_failure_text(raw, 250)
}

fn merge_persisted_queue(saved: &mut Value, queue: &Value) -> Result<(), String> {
    if !saved.is_object() || !queue.is_object() {
        return Err("Saved playback checkpoint is invalid".into());
    }
    // Legacy pairs have neither revision. Once either component uses occurrence
    // identity, both revisions must match before any session position is reused.
    let has_identity = queue.get("entryIds").is_some()
        || queue.get("queueRevision").is_some()
        || saved.get("queueRevision").is_some()
        || saved.get("currentEntryId").is_some();
    if has_identity {
        let revision = queue["queueRevision"]
            .as_u64()
            .ok_or("Saved playback queue revision is invalid")?;
        if saved["queueRevision"].as_u64() != Some(revision) {
            return Err("Saved playback queue and session revisions do not match".into());
        }
        saved["entryIds"] = queue["entryIds"].clone();
    }
    saved["tracks"] = queue["tracks"].clone();
    if let Some(contexts) = queue.get("queueLoudnessContexts") {
        saved["queueLoudnessContexts"] = contexts.clone();
    }
    if let Some(order) = queue.get("unshuffledEntryIds") {
        saved["unshuffledEntryIds"] = order.clone();
    }
    for key in [
        "userQueuedEntryIds",
        "queueSources",
        "contextName",
        "queueManifestRefs",
    ] {
        if let Some(value) = queue.get(key) {
            saved[key] = value.clone();
        }
    }
    Ok(())
}

/// Validate an engine-switch checkpoint without mutating the running player.
/// Explicit occurrence IDs are mandatory; legacy ID regeneration is not safe here.
fn engine_switch_checkpoint(saved: &Value, store: &Arc<Store>) -> Result<(Value, Value), String> {
    let tracks = saved["tracks"]
        .as_array()
        .ok_or("Engine-switch queue is missing")?;
    let entries = saved["entryIds"]
        .as_array()
        .ok_or("Engine-switch occurrence IDs are missing")?;
    if entries.len() != tracks.len()
        || entries.iter().any(|id| {
            id.as_str().is_none_or(|id| {
                id.is_empty() || id.len() > 128 || id.chars().any(char::is_control)
            })
        })
        || saved["position"]
            .as_f64()
            .is_none_or(|position| !position.is_finite() || position < 0.)
        || saved["volume"]
            .as_f64()
            .is_none_or(|volume| !volume.is_finite() || !(0. ..=1.).contains(&volume))
        || !matches!(saved["repeat"].as_str(), Some("off" | "all" | "one"))
        || saved["shuffle"].as_bool().is_none()
    {
        return Err("Engine-switch checkpoint is invalid".into());
    }
    let mut restored = State::for_store(store);
    restore_state(&mut restored, saved)?;
    let queue = restored.queue_checkpoint_value();
    let session = json!({"index":restored.index,"currentEntryId":restored.entries.get(restored.index),"queueRevision":restored.queue_revision,"position":restored.position,"volume":restored.volume,"repeat":restored.repeat,"shuffle":restored.shuffle,"finished":false});
    Ok((queue, session))
}

fn restore_state(state: &mut State, saved: &Value) -> Result<(), String> {
    let raw_tracks = saved["tracks"]
        .as_array()
        .ok_or("Saved playback queue is invalid")?;
    let manifests: HashMap<String, String> = saved
        .get("queueManifestRefs")
        .map(|value| {
            serde_json::from_value(value.clone())
                .map_err(|_| "Saved playback manifests are invalid")
        })
        .transpose()?
        .unwrap_or_default();
    let saved_entries: Vec<String> =
        serde_json::from_value(saved["entryIds"].clone()).unwrap_or_default();
    let saved_entry_set: HashSet<&String> = saved_entries.iter().collect();
    if manifests.iter().any(|(entry, manifest)| {
        !saved_entry_set.contains(entry)
            || manifest.len() != 64
            || !manifest.bytes().all(|b| b.is_ascii_hexdigit())
    }) || raw_tracks.len().saturating_sub(manifests.len()) > 10000
    {
        return Err("Saved playback queue is too large or has invalid manifest references".into());
    }
    let source_bytes = saved
        .get("queueSources")
        .map_or(0, |value| value.to_string().len());
    let record_bytes = raw_tracks
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            saved_entries
                .get(*index)
                .is_some_and(|entry| manifests.contains_key(entry))
        })
        .map(|(_, track)| track["id"].as_str().map_or(0, str::len) + 320)
        .sum::<usize>()
        .saturating_add(source_bytes.saturating_mul(2));
    if !manifests.is_empty()
        && (record_bytes > MAX_VIEW_RECORD_BYTES
            || view_live_bytes(
                raw_tracks
                    .iter()
                    .map(|track| track["id"].as_str().map_or(0, str::len)),
                source_bytes,
            )
            .is_none_or(|bytes| bytes > MAX_VIEW_LIVE_BYTES))
    {
        return Err("Saved library queue exceeds the playback memory budget".into());
    }
    let tracks = raw_tracks
        .iter()
        .enumerate()
        .map(|(index, raw)| {
            if saved_entries
                .get(index)
                .is_some_and(|entry| manifests.contains_key(entry))
            {
                let id = raw["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or("Saved playback view identity is invalid")?;
                Ok(view_track_identity(id.to_owned()))
            } else {
                let mut track = raw.clone();
                crate::metadata_normalization::repair_legacy_youtube_caption(&mut track);
                serde_json::from_value::<Track>(track)
                    .map_err(|_| "Saved playback queue is invalid")
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    if tracks.iter().any(directory_radio::temporary) {
        return Err(
            "A temporary station cannot be restored. Choose it from Discover stations.".into(),
        );
    }
    let has_identity = saved.get("entryIds").is_some()
        || saved.get("queueRevision").is_some()
        || saved.get("currentEntryId").is_some();
    let (entries, queue_revision, index) = if has_identity {
        let entries: Vec<String> = serde_json::from_value(saved["entryIds"].clone())
            .map_err(|_| "Saved playback occurrence IDs are invalid")?;
        if entries.len() != tracks.len()
            || entries.iter().any(|entry| entry.trim().is_empty())
            || entries.iter().collect::<HashSet<_>>().len() != entries.len()
        {
            return Err("Saved playback occurrence IDs must be unique and match the queue".into());
        }
        let revision = saved["queueRevision"]
            .as_u64()
            .ok_or("Saved playback queue revision is invalid")?;
        let index = if tracks.is_empty() {
            if !saved["currentEntryId"].is_null() {
                return Err("Saved playback current occurrence is invalid".into());
            }
            0
        } else {
            let current = saved["currentEntryId"]
                .as_str()
                .ok_or("Saved playback current occurrence is missing")?;
            entries
                .iter()
                .position(|entry| entry == current)
                .ok_or("Saved playback current occurrence is not in the queue")?
        };
        (entries, Some(revision), index)
    } else {
        let entries = tracks
            .iter()
            .map(|_| uuid::Uuid::new_v4().to_string())
            .collect();
        let index =
            (saved["index"].as_u64().unwrap_or(0) as usize).min(tracks.len().saturating_sub(1));
        (entries, None, index)
    };
    let mut loudness_queue_contexts = saved
        .get("queueLoudnessContexts")
        .map(|value| {
            serde_json::from_value::<HashMap<String, crate::loudness::LoudnessResourceIdentity>>(
                value.clone(),
            )
            .map_err(|_| "Saved album loudness queue contexts are invalid")
        })
        .transpose()?
        .unwrap_or_default();
    loudness_queue_contexts.retain(|entry_id, resource| {
        let Some(index) = entries.iter().position(|entry| entry == entry_id) else {
            return false;
        };
        resource.validate().is_ok()
            && resource.members.iter().any(|member| {
                loudness_album_resource_matches_track(resource, &tracks[index], member)
            })
    });
    // Validate fallible fields before changing the live queue.
    let position = playback_position_value(saved.get("position"), 0.)?;
    let volume = positive(saved.get("volume"), 0.8)?.min(1.);
    state.queue = tracks;
    state.view_manifests = manifests;
    state.view_leases.clear();
    state.hydrated_view_entries.clear();
    state.pause_after_entry_id = None;
    state.entries = entries;
    state.unshuffled_entries = if saved["shuffle"] == true {
        serde_json::from_value::<Vec<String>>(saved["unshuffledEntryIds"].clone())
            .ok()
            .filter(|order| {
                order.len() == state.entries.len()
                    && order.iter().collect::<HashSet<_>>() == state.entries.iter().collect()
            })
    } else {
        None
    };
    state.loudness_queue_contexts = loudness_queue_contexts;
    // Queues saved before origins existed have no flag: all context.
    state.user_queued_entries = saved
        .get("userQueuedEntryIds")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .filter(|id| state.entries.iter().any(|entry| entry == id))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    // Optional and advisory: queues saved before sources existed have none.
    state.queue_sources = saved
        .get("queueSources")
        .and_then(|value| {
            serde_json::from_value::<HashMap<String, QueueSource>>(value.clone()).ok()
        })
        .unwrap_or_default();
    state.queue_context_name = queue_context_name(saved.get("contextName"));
    state.queue_undo = None;
    state.queue_addition_undo = None;
    mark_queue_changed(state);
    if let Some(revision) = queue_revision {
        state.queue_revision = revision;
    }
    state.persisted_queue_revision = None;
    state.persisted_session = None;
    state.published_queue_revision = None;
    state.index = index;
    state.position = position;
    state.duration = state
        .track()
        .and_then(|track| match &track.playback_range {
            Some(range) => Some(range.end_time - range.start_time),
            None => track.duration_seconds,
        })
        .filter(|duration| duration.is_finite() && *duration > 0. && *duration >= position)
        .unwrap_or(0.);
    state.volume = volume;
    state.repeat = saved["repeat"]
        .as_str()
        .filter(|s| ["one", "all", "off"].contains(s))
        .unwrap_or("off")
        .into();
    state.shuffle = saved["shuffle"].as_bool().unwrap_or(false);
    state.status = if state.queue.is_empty() {
        "idle"
    } else if saved["finished"].as_bool().unwrap_or(false) {
        "ended"
    } else {
        "paused"
    }
    .into();
    if state.status == "ended" {
        state.message = "Queue finished".into();
    } else if state.status == "paused" {
        settle_restored_track_end(state);
        if state.status == "paused" {
            state.duration = state
                .track()
                .and_then(|track| match &track.playback_range {
                    Some(range) => Some(range.end_time - range.start_time),
                    None => track.duration_seconds,
                })
                .filter(|duration| {
                    duration.is_finite() && *duration > 0. && *duration >= state.position
                })
                .unwrap_or(0.);
        }
    }
    Ok(())
}

/// Only called after a clean, owned EOF. Use the normal queue order and
/// wrap on repeat-all, skipping repeat-one once. With no successor leave
/// the last entry ready to replay without signalling a radio continuation.
fn take_pause_successor(state: &mut State) -> Option<usize> {
    if !state.pause_at_end() {
        return None;
    }
    state.clear_current_marker();
    state.fading = None;
    Some(directory_radio::next_on_its_own(&state, state.index, false).unwrap_or(state.index))
}

fn select_paused_successor(state: &mut State, index: usize) {
    state.index = index;
    state.position = 0.;
    state.recorded = false;
    state.preview_source_entry = None;
    state.loudness_status = crate::loudness_manager::LoudnessStatus::off();
    clear_current_source_failure(state);
    reset_failed_resume_diagnostics(state);
    restore_needs_no_resolution(state, true);
}

fn queue_next(
    len: usize,
    index: usize,
    repeat: &str,
    direction: i32,
    ended: bool,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    if ended && repeat == "one" {
        return Some(index);
    }
    if direction < 0 {
        return Some(index.saturating_sub(1));
    }
    if index + 1 < len {
        Some(index + 1)
    } else if repeat == "all" {
        Some(0)
    } else {
        None
    }
}

/// A restored position this close to the end of the track has nothing left to
/// play; resolving it only produces "Audio stream ended before the recording
/// finished".
const RESTORED_END_TOLERANCE_SECONDS: f64 = 0.5;

/// The radio delay applies from the next station start. Pressing play after Stop
/// (or after a failure) is one, although it keeps the listening session. A
/// reconnect or seek within running playback keeps the delay it started with.
fn reads_radio_delay(resume: bool, session: &str, status: &str) -> bool {
    !resume || session.is_empty() || matches!(status, "idle" | "failed")
}

#[test]
fn play_after_stop_takes_the_radio_delay_now_set() {
    assert!(reads_radio_delay(false, "s", "playing"));
    assert!(reads_radio_delay(true, "", "paused"));
    assert!(reads_radio_delay(true, "s", "idle"));
    assert!(reads_radio_delay(true, "s", "failed"));
    for running in ["playing", "buffering", "resolving", "paused"] {
        assert!(!reads_radio_delay(true, "s", running), "{running}");
    }
}

fn defer_paused_radio_restore(state: &mut State, paused: bool) -> bool {
    if !paused || !state.track().is_some_and(|track| track.provider == "radio") {
        return false;
    }
    state.status = "stopped".into();
    state.message = "Press play to tune in".into();
    state.position = 0.;
    true
}

/// The command has cancelled the old generation. Discard its session too,
/// so resume starts a fresh resolver at this occurrence's relative position.
fn restore_needs_no_resolution(state: &mut State, paused: bool) -> bool {
    state.session.clear();
    state.operation_id = None;
    state.candidate = None;
    state.explicit_source = false;
    state.output_ready = false;
    state.decoder_diagnostics = None;
    state.native_decoder_diagnostic = None;
    state.quality = json!({});
    state.station = None;
    state.radio_now = Value::Null;
    state.radio_history.clear();
    state.radio_queue_history.clear();
    state.radio_occurrence_id = None;
    state.radio_metadata_identity = None;
    state.pause_when_ready = false;
    state.natural_queue_end = false;
    state.first_audio_ms = None;
    state.source_ready_ms = None;
    state.last_buffering = None;
    state.recovery_deadline = None;
    let finished = settle_restored_track_end(state);
    if !paused && !finished {
        return false;
    }
    let range = state.track().and_then(|track| track.playback_range.clone());
    state.offset = range.as_ref().map_or(0., |r| r.start_time);
    state.end = range.as_ref().map(|r| r.end_time);
    state.duration_verified = range.is_some();
    state.duration = range.map_or_else(
        || state.track().and_then(|t| t.duration_seconds).unwrap_or(0.),
        |r| r.end_time - r.start_time,
    );
    if !finished && !defer_paused_radio_restore(state, true) {
        state.status = "paused".into();
        state.message = "Paused".into();
    }
    true
}

fn restored_track_is_at_end(track: &Track, position: f64) -> bool {
    let duration = track
        .playback_range
        .as_ref()
        .map_or(track.duration_seconds, |range| {
            Some(range.end_time - range.start_time)
        });
    position > 0.
        && duration.is_some_and(|duration| {
            duration.is_finite()
                && duration > 0.
                && position >= duration - RESTORED_END_TOLERANCE_SECONDS
        })
}

fn settle_restored_track_end(state: &mut State) -> bool {
    if !state
        .track()
        .is_some_and(|track| restored_track_is_at_end(track, state.position))
    {
        return false;
    }
    let natural_end = is_natural_queue_end(state.queue.len(), state.index, &state.repeat, true);
    state.position = 0.;
    match directory_radio::next_on_its_own(&state, state.index, true) {
        Some(index) => {
            state.index = index;
            state.duration = 0.;
            false
        }
        None => {
            finish_queue(state, natural_end);
            true
        }
    }
}

fn finish_queue(state: &mut State, natural_end: bool) {
    state.status = "ended".into();
    state.natural_queue_end = natural_end;
    if natural_end {
        state.pause_after_entry_id = None;
    }
    state.message = "Queue finished".into();
}

fn is_natural_queue_end(len: usize, index: usize, repeat: &str, ended: bool) -> bool {
    ended && repeat == "off" && len > 0 && index + 1 >= len
}

fn sort_upcoming(
    state: &mut State,
    field: &str,
    descending: bool,
    collator: &icu_collator::CollatorBorrowed<'static>,
) {
    let start = state.index.saturating_add(1).min(state.queue.len());
    if state.queue.len().saturating_sub(start) < 2 || field == "sourceOrder" {
        return;
    }
    let mut upcoming = (start..state.queue.len())
        .map(|index| (state.queue[index].clone(), state.entries[index].clone()))
        .collect::<Vec<_>>();
    upcoming.sort_by(|(left, _), (right, _)| {
        compare_track_sort_values(left, right, field, descending, collator)
    });
    for (index, (track, entry)) in (start..state.queue.len()).zip(upcoming) {
        state.queue[index] = track;
        state.entries[index] = entry;
    }
    if state.unshuffled_entries.is_some() {
        state.unshuffled_entries = Some(state.entries.clone());
    }
    mark_queue_changed(state);
}

fn compare_track_sort_values(
    left: &Track,
    right: &Track,
    field: &str,
    descending: bool,
    collator: &icu_collator::CollatorBorrowed<'static>,
) -> std::cmp::Ordering {
    let left_value = track_sort_value(left, field);
    let right_value = track_sort_value(right, field);
    compare_sort_values(
        left_value.as_ref(),
        right_value.as_ref(),
        descending,
        collator,
    )
}

fn compare_sort_values(
    left_value: Option<&TrackSortValue>,
    right_value: Option<&TrackSortValue>,
    descending: bool,
    collator: &icu_collator::CollatorBorrowed<'static>,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (left_value, right_value) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(left), Some(right)) => {
            let ordering = match (left, right) {
                (TrackSortValue::Number(a), TrackSortValue::Number(b)) => a.total_cmp(&b),
                (TrackSortValue::Text(a), TrackSortValue::Text(b)) => collator.compare(&a, &b),
                _ => Ordering::Equal,
            };
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        }
    }
}

enum TrackSortValue {
    Number(f64),
    Text(String),
}

fn track_sort_value(track: &Track, field: &str) -> Option<TrackSortValue> {
    let number = |value: Option<f64>| {
        value
            .filter(|value| value.is_finite() && *value >= 0.)
            .map(TrackSortValue::Number)
    };
    let text = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| TrackSortValue::Text(value.to_lowercase()))
    };
    let count = |keys: &[&str]| {
        let top = keys.iter().find_map(|key| track.provenance.get(*key));
        let remote = track.provenance.get("remoteCatalog");
        top.and_then(numeric_sort_value).or_else(|| {
            keys.iter()
                .find_map(|key| remote.and_then(|value| value.get(*key)))
                .and_then(numeric_sort_value)
        })
    };
    match field {
        "title" => text(Some(&track.title)),
        "artist" => text(Some(&track.artist)),
        "album" => text(track.album.as_deref()),
        "duration" => {
            let seconds = track
                .playback_range
                .as_ref()
                .map(|range| range.end_time - range.start_time)
                .or(track.duration_seconds)?;
            (seconds.is_finite() && seconds > 0.).then(|| TrackSortValue::Number(seconds.floor()))
        }
        "releaseDate" => date_sort_value(
            track
                .release_date
                .as_deref()
                .or(track.recording_date.as_deref()),
        ),
        "dateAdded" => date_sort_value(
            ["dateAdded", "addedAt", "importedAt", "createdAt"]
                .iter()
                .find_map(|key| {
                    track
                        .provenance
                        .get(*key)
                        .and_then(serde_json::Value::as_str)
                }),
        ),
        "bpm" => number(track.bpm.filter(|value| *value > 0.)),
        "plays" => count(&["plays", "playCount", "play_count"]),
        "views" => count(&["views", "viewCount", "view_count"]),
        "key" => camelot_sort_value(track.key.as_deref()?),
        _ => None,
    }
}

fn numeric_sort_value(value: &Value) -> Option<TrackSortValue> {
    burrata_store::track_sort_text::parse_sort_count(value).map(TrackSortValue::Number)
}

fn date_sort_value(value: Option<&str>) -> Option<TrackSortValue> {
    burrata_store::track_sort_text::parse_sort_date(value?)
        .map(|timestamp| TrackSortValue::Number(timestamp as f64))
}

fn camelot_sort_value(value: &str) -> Option<TrackSortValue> {
    burrata_store::track_sort_text::parse_sort_key(value)
        .map(|sort_value| TrackSortValue::Number(sort_value as f64))
}

/// A catalog ID that is not saved locally. When the Spotify lookup that would
/// have supplied it is rate limited, say so instead of "not found".
pub fn missing_track_error(id: &str) -> String {
    if id.starts_with("spotify:") {
        if let Some(reason) = burrata_providers::remote_playlists::spotify_rate_limited_reason() {
            return format!("{reason}: {id}");
        }
    }
    format!("Track not found: {id}")
}

fn should_skip_failed_track(message: &str) -> bool {
    burrata_core::playback_failure::should_skip_recording(
        &burrata_core::playback_failure::classify(message),
    )
}

// Called only after this occurrence has exhausted its available recovery. A
// provider/network failure is not evidence that the next occurrence will fail.
fn should_skip_exhausted_failure(message: &str) -> bool {
    use burrata_core::playback_failure::FailureCategory;
    if matches!(
        message,
        "Local file is missing or has changed. Reconnect its folder or choose another file."
            | "Local audio is not registered in the library"
    ) {
        return true;
    }
    !matches!(
        burrata_core::playback_failure::classify(message).category,
        FailureCategory::Cancelled | FailureCategory::Output | FailureCategory::Storage
    )
}

/// Matches `playback_sources::validate_failed_candidates`.
const MAX_STARTUP_FAILED_SOURCES: usize = 2;

fn begin_startup_source_rescue(state: &mut State, trigger: RecoveryTrigger) {
    state.startup_source_rescue = true;
    if let Some(candidate) = state.candidate.clone() {
        remember_startup_failed_source(state, &candidate.provider, &candidate.id);
    }
    state.recovery_deadline = Some(state.request_started + state.startup_budget);
    state.recovered_audio_since = None;
    state.healthy_output_since = None;
    state.replace_source_on_recovery = false;
    record_recovery_facts(state, trigger);
}

fn bind_startup_rescue_generation(state: &mut State) {
    if state.startup_source_rescue && state.startup_rescue_generation.is_none() {
        state.startup_rescue_generation = Some(state.generation);
    }
}

fn record_startup_transition(state: &State, phase: &'static str) {
    if !burrata_providers::playback_diagnostics::is_enabled() {
        return;
    }
    let trace = burrata_providers::playback_sources::SourceTrace::new(
        state.operation_id.clone(),
        None,
        None,
    );
    trace.event(phase, state.track().map_or("other", |track| track.provider.as_str()), json!({
        "generation":state.generation,
        "elapsedMs":state.request_started.elapsed().as_millis(),
        "remainingMs":restart_deadline(state).saturating_duration_since(Instant::now()).as_millis(),
    }));
}

fn can_rescue_startup_source(
    state: &State,
    settings: &burrata_core::models::Settings,
    message: &str,
    trigger: RecoveryTrigger,
) -> bool {
    use burrata_core::playback_failure::FailureCategory;
    let failure = burrata_core::playback_failure::classify(message);
    trigger == RecoveryTrigger::SourceResolution
        && Instant::now() < state.request_started + state.startup_budget
        && !state.startup_source_rescue
        && state.first_audio_ms.is_none()
        && state.seek_requested.is_none()
        && state.station.is_none()
        && !state.explicit_source
        && !state.bypass_failed_local
        && !matches!(
            failure.category,
            FailureCategory::Cancelled | FailureCategory::Output | FailureCategory::Storage
        )
        // An exhausted recording verdict (no results / every source rejected
        // as a different recording) would only repeat on another pass.
        // ...unless a provider's search did not finish, so it never had a chance.
        && (!burrata_core::playback_failure::should_skip_recording(&failure)
            || incomplete_provider_search(state))
        && state.track().is_some_and(|track| {
            track.provider != "radio"
                && (track.local_path.is_none() || state.playback_startup_evidence.missing_download)
                && !burrata_providers::playback_sources::source_resolution_is_pinned(track, false, settings, false)
        })
}

fn incomplete_provider_search(state: &State) -> bool {
    use burrata_core::playback_failure::{FailureCategory, ProviderAttemptPhase};
    state.failure_attempt_generation == Some(state.generation)
        && state.failure_provider_attempts.iter().any(|attempt| {
            attempt.phase == ProviderAttemptPhase::Search
                && matches!(
                    attempt.category,
                    FailureCategory::Timeout
                        | FailureCategory::Network
                        | FailureCategory::RateLimited
                )
        })
}

fn remember_startup_failed_source(state: &mut State, provider: &str, id: &str) {
    if provider.is_empty() || id.is_empty() {
        return;
    }
    let key = (provider.to_owned(), id.to_owned());
    state.startup_failed_sources.retain(|entry| entry != &key);
    state.startup_failed_sources.push(key);
    while state.startup_failed_sources.len() > MAX_STARTUP_FAILED_SOURCES {
        state.startup_failed_sources.remove(0);
    }
}

fn startup_rescue_exclusions(
    state: &State,
) -> Vec<burrata_providers::playback_sources::FailedPlaybackCandidate> {
    if !state.startup_source_rescue {
        return Vec::new();
    }
    state
        .startup_failed_sources
        .iter()
        .filter(|(provider, id)| {
            !provider.is_empty()
                && provider.len() <= 32
                && provider.bytes().all(|byte| byte.is_ascii_lowercase())
                && id.len() <= 512
                && !id.chars().any(char::is_control)
        })
        .map(
            |(provider, id)| burrata_providers::playback_sources::FailedPlaybackCandidate {
                provider: provider.clone(),
                id: id.clone(),
            },
        )
        .collect()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum RecoveryTrigger {
    OutputFailed,
    PrematureEnded,
    SourceResolution,
    SteadyBufferingTimeout,
}

// Retain the failing decoder facts across recovery and successful audio.
fn record_recovery_facts(state: &mut State, trigger: RecoveryTrigger) {
    let causes = state
        .last_recovery
        .as_ref()
        .and_then(|value| value.get("causes"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let trigger = match trigger {
        RecoveryTrigger::OutputFailed => "output_failed",
        RecoveryTrigger::PrematureEnded => "premature_ended",
        RecoveryTrigger::SourceResolution => "source_resolution",
        RecoveryTrigger::SteadyBufferingTimeout => "steady_buffering_timeout",
    };
    let operation = |value: &Option<String>| {
        value
            .as_deref()
            .filter(|v| {
                v.len() <= 80
                    && !v.is_empty()
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
            })
            .map(str::to_owned)
    };
    const MAX_COUNTER: u64 = (1u64 << 53) - 1;
    let decoder = state.decoder_diagnostics.as_ref().map(|d| json!({
        "decoderKind": match d.decoder_kind.as_str() { "rodio" => "rodio", "ffmpeg" => "ffmpeg", "experimental-opus" => "experimental_opus", _ => "other" },
        "readerReused":d.reader_reused,"decoderReused":d.decoder_reused,
        "bytesRead":d.bytes_read.min(MAX_COUNTER),"bytesReceived":d.bytes_received.min(MAX_COUNTER),
        "inputContentLength":d.input_content_length.map(|n|n.min(MAX_COUNTER)),
        "contentRangeTotal":d.content_range_total.map(|n|n.min(MAX_COUNTER)),
        "countersCapped":d.bytes_read>MAX_COUNTER||d.bytes_received>MAX_COUNTER||d.input_content_length.is_some_and(|n|n>MAX_COUNTER)||d.content_range_total.is_some_and(|n|n>MAX_COUNTER)
    }));
    state.last_recovery = Some(json!({"version":1,"trigger":trigger,
        "generation":state.generation,"seekSerial":state.seek_serial,
        "operationId":operation(&state.operation_id),"seekOperationId":operation(&state.seek_operation_id),
        "recoveryAttempt":state.recovery.saturating_add(1),
        "positionSeconds":state.position.is_finite().then_some(state.position.max(0.)),
        "decoderEvidence":"last_started_snapshot","decoder":decoder,"causes":causes}));
}

fn record_recovery_cause(state: &mut State, message: &str) {
    let operation = state.operation_id.clone();
    let value = state.last_recovery.get_or_insert_with(|| json!({}));
    if value["operationId"].as_str() != operation.as_deref() {
        *value = json!({"operationId":operation});
    }
    if !value["causes"].is_array() {
        value["causes"] = json!([]);
    }
    let causes = value["causes"].as_array_mut().unwrap();
    if causes.len() >= 4 {
        causes.remove(0);
    }
    causes.push(json!(burrata_core::playback_failure::classify(message)));
}

fn can_bypass_failed_local(
    state: &State,
    settings: &burrata_core::models::Settings,
    message: &str,
    trigger: RecoveryTrigger,
) -> bool {
    let Some(track) = state.track() else {
        return false;
    };
    let failure = burrata_core::playback_failure::classify(message);
    let lower = message.to_ascii_lowercase();
    let per_file_access = failure.category
        == burrata_core::playback_failure::FailureCategory::Storage
        && (lower.contains("permission denied") || lower.contains("local file"))
        && ![
            "disk full",
            "no space",
            "quota",
            "read-only",
            "readonly",
            "database",
            "temporary storage",
        ]
        .iter()
        .any(|term| lower.contains(term));
    let now = Instant::now();
    trigger == RecoveryTrigger::OutputFailed
        && !state.bypass_failed_local
        && state.recovery < burrata_core::playback_policy::MAX_RECOVERY_ATTEMPTS
        && state.quality["sourceKind"] == "localAsset"
        && burrata_providers::playback_sources::can_bypass_failed_local(
            track,
            state.explicit_source,
            settings,
        )
        && !matches!(
            failure.category,
            burrata_core::playback_failure::FailureCategory::Cancelled
                | burrata_core::playback_failure::FailureCategory::Output
        )
        && (failure.category != burrata_core::playback_failure::FailureCategory::Storage
            || per_file_access)
        && state
            .recovery_deadline
            .is_none_or(|deadline| now < deadline)
        && state
            .seek_requested
            .is_none_or(|started| now < started + state.startup_budget)
        && (state.first_audio_ms.is_some() || now < state.request_started + state.startup_budget)
}

fn can_retry_failed_stream(state: &State, message: &str) -> bool {
    can_retry_failed_stream_at_stage(state, message, false)
}
fn can_retry_failed_stream_at_stage(state: &State, message: &str, output_failed: bool) -> bool {
    let failure = burrata_core::playback_failure::classify(message);
    let decoder_terminated = output_failed
        && failure.category == burrata_core::playback_failure::FailureCategory::Output
        && failure.scope == burrata_core::playback_failure::FailureScope::Source;
    let local_decoder =
        decoder_terminated && state.quality["sourceKind"].as_str() == Some("localAsset");
    let now = Instant::now();
    let startup_transport = output_failed
        && message.contains("Native HTTP")
        && failure.retryable
        && matches!(
            failure.scope,
            burrata_core::playback_failure::FailureScope::Source
                | burrata_core::playback_failure::FailureScope::Global
        )
        && now < state.request_started + state.startup_budget;
    // A native HTTP failure can start a same-source refresh before first audio.
    // If that fresh URL is also denied, allow the bounded second recovery to
    // exclude this candidate and run normal source fallback within the same
    // request deadline. Initial resolver failures have no recent stall and do
    // not gain another attempt here.
    let refreshed_source_denied = !output_failed
        && state.first_audio_ms.is_none()
        && state.recovery == 1
        && failure.retryable
        && matches!(
            failure.category,
            burrata_core::playback_failure::FailureCategory::Network
                | burrata_core::playback_failure::FailureCategory::RateLimited
                | burrata_core::playback_failure::FailureCategory::SourceAccess
                | burrata_core::playback_failure::FailureCategory::SourceUnavailable
        )
        && matches!(
            failure.scope,
            burrata_core::playback_failure::FailureScope::Source
                | burrata_core::playback_failure::FailureScope::Global
        )
        && now < state.request_started + state.startup_budget
        && state
            .recent_stall
            .as_ref()
            .is_some_and(|(track_id, candidate_key, at)| {
                let current_track = state.track().map(|track| track.id.as_str());
                let current_candidate = state
                    .candidate
                    .as_ref()
                    .map(|candidate| format!("{}:{}", candidate.provider, candidate.id));
                current_track == Some(track_id.as_str())
                    && current_candidate.as_deref() == Some(candidate_key.as_str())
                    && now >= *at
                    && now.duration_since(*at) <= RECURRING_STALL_WINDOW
            });
    (state.first_audio_ms.is_some() || startup_transport || refreshed_source_denied)
        && state.recovery < max_recovery_attempts(state)
        && state
            .recovery_deadline
            .is_none_or(|deadline| Instant::now() < deadline)
        && state
            .seek_requested
            .is_none_or(|started| Instant::now() < started + state.startup_budget)
        && (state.candidate.is_some() || state.station.is_some() || local_decoder)
        && failure.category != burrata_core::playback_failure::FailureCategory::Cancelled
        && (failure.category != burrata_core::playback_failure::FailureCategory::Output
            || decoder_terminated)
}

fn deadline_failure_for_active_operation(
    state: &State,
    generation: u64,
    seek_epoch: Option<u64>,
) -> Option<&'static str> {
    if state.generation != generation
        || seek_epoch.is_some_and(|epoch| state.seek_watchdog_epoch != epoch)
        || state.cancel.as_ref().is_some_and(|cancel| *cancel.borrow())
    {
        return None;
    }
    match (state.status.as_str(), seek_epoch) {
        ("resolving" | "buffering", Some(_)) => Some("Playback seek timed out"),
        ("resolving", None) => Some("Playback startup timed out"),
        ("buffering", None) => Some(burrata_core::playback_failure::STARTUP_BUFFERING_TIMEOUT),
        _ => None,
    }
}

fn claim_recovery_failure_generation(state: &mut State, generation: u64) -> bool {
    if state.generation != generation || state.recovery_failure_generation == Some(generation) {
        return false;
    }
    // Multiple watchdog/decoder callbacks can converge on one source failure.
    state.recovery_failure_generation = Some(generation);
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecurringStallDecision {
    NoRepeatedStall,
    ReplaceSource,
    Exhausted,
}

fn record_recurring_transport_stall(state: &mut State, now: Instant) -> RecurringStallDecision {
    if state.station.is_some()
        || state.seek_requested.is_some()
        || state.recovery >= max_recovery_attempts(state)
    {
        return RecurringStallDecision::NoRepeatedStall;
    }
    let (Some(track), Some(candidate)) = (state.track(), state.candidate.as_ref()) else {
        return RecurringStallDecision::NoRepeatedStall;
    };
    if candidate.provider.is_empty() || candidate.id.is_empty() {
        return RecurringStallDecision::NoRepeatedStall;
    }
    let track_id = track.id.clone();
    let candidate_key = format!("{}:{}", candidate.provider, candidate.id);
    let repeated = state
        .recent_stall
        .as_ref()
        .is_some_and(|(old_track, old_candidate, at)| {
            old_track == &track_id
                && old_candidate == &candidate_key
                && now >= *at
                && now.duration_since(*at) <= RECURRING_STALL_WINDOW
        });
    if repeated {
        state.recent_stall = None;
        return if state.recurring_source_swaps < MAX_RECURRING_SOURCE_SWAPS {
            RecurringStallDecision::ReplaceSource
        } else {
            RecurringStallDecision::Exhausted
        };
    }
    state.recent_stall = Some((track_id, candidate_key, now));
    RecurringStallDecision::NoRepeatedStall
}

fn remember_failed_recurring_candidate(state: &mut State, candidate: &Candidate) {
    if candidate.provider.is_empty() || candidate.id.is_empty() {
        return;
    }
    let key = (candidate.provider.clone(), candidate.id.clone());
    state
        .failed_recurring_candidates
        .retain(|entry| entry != &key);
    state.failed_recurring_candidates.push(key);
    if state.failed_recurring_candidates.len() > MAX_RECURRING_SOURCE_SWAPS as usize {
        state.failed_recurring_candidates.remove(0);
    }
}

fn failure_counts_as_native_transport_stall(trigger: RecoveryTrigger, message: &str) -> bool {
    if matches!(
        trigger,
        RecoveryTrigger::SteadyBufferingTimeout | RecoveryTrigger::PrematureEnded
    ) {
        return true;
    }
    if trigger != RecoveryTrigger::OutputFailed {
        return false;
    }
    let failure = burrata_core::playback_failure::classify(message);
    failure.retryable
        && matches!(
            failure.category,
            burrata_core::playback_failure::FailureCategory::Network
                | burrata_core::playback_failure::FailureCategory::RateLimited
                | burrata_core::playback_failure::FailureCategory::SourceAccess
                | burrata_core::playback_failure::FailureCategory::SourceUnavailable
        )
}

fn has_native_stall_history(state: &State) -> bool {
    state.recent_stall.is_some() || state.recurring_source_swaps > 0
}

fn clear_native_stall_history(state: &mut State) {
    state.recent_stall = None;
    state.recurring_source_swaps = 0;
    state.failed_recurring_candidates.clear();
}

fn native_recovery_output_is_healthy(
    since: Option<(Instant, f64, u64)>,
    now: Instant,
    position: f64,
    seek_serial: u64,
) -> bool {
    since.is_some_and(|(started, initial_position, initial_seek_serial)| {
        initial_seek_serial == seek_serial
            && now >= started
            && now.duration_since(started) >= RECOVERY_HEALTHY_RESET
            && position.is_finite()
            && initial_position.is_finite()
            && position - initial_position >= RECOVERY_HEALTHY_RESET.as_secs_f64()
    })
}

/// A YouTube track that *is* one video (`youtube:<id>`), such as a long Tiny
/// Desk concert. Its recovery refreshes that same video at the current
/// position; another upload is never an acceptable substitute.
fn explicit_youtube_video(track: &Track) -> bool {
    track.provider == "youtube"
        && !track.provider_id.is_empty()
        && track.id.strip_prefix("youtube:") == Some(track.provider_id.as_str())
        && track.local_path.is_none()
        && track.playback_range.is_none()
}

/// Same-video refreshes after audio started. A mid-stream stall, 403 or URL
/// expiry on a long video gets more bounded fresh-URL attempts (with backoff)
/// before the occurrence is given up; everything else keeps the shared limit.
const EXPLICIT_YOUTUBE_MAX_RECOVERY_ATTEMPTS: u8 = 4;

fn max_recovery_attempts(state: &State) -> u8 {
    if state.first_audio_ms.is_some()
        && state.station.is_none()
        && state.track().is_some_and(explicit_youtube_video)
    {
        EXPLICIT_YOUTUBE_MAX_RECOVERY_ATTEMPTS
    } else {
        burrata_core::playback_policy::MAX_RECOVERY_ATTEMPTS
    }
}

/// Backoff before the second and later same-video refreshes: 1 s, 2 s, 4 s.
fn explicit_youtube_recovery_backoff(recovery: u8, track: &Track) -> Duration {
    if recovery < 2 || !explicit_youtube_video(track) {
        return Duration::ZERO;
    }
    Duration::from_secs(1u64 << (recovery - 2).min(2))
}

fn recovery_can_replace_source(
    attempt: u8,
    explicit: bool,
    track: &Track,
    settings: &burrata_core::models::Settings,
) -> bool {
    if explicit_youtube_video(track) {
        return false;
    }
    burrata_core::playback_policy::recovery_step(
        attempt,
        !explicit
            && !burrata_providers::playback_sources::source_resolution_is_pinned(
                track, false, settings, true,
            ),
    ) == burrata_core::playback_policy::RecoveryStep::VerifiedAlternative
}

fn recovery_should_replace_source(
    attempt: u8,
    explicit: bool,
    track: &Track,
    settings: &burrata_core::models::Settings,
    recurring_stall: bool,
    source_swaps: u8,
) -> bool {
    (recovery_can_replace_source(attempt, explicit, track, settings)
        || recurring_stall && recovery_can_replace_source(2, explicit, track, settings))
        && source_swaps < MAX_RECURRING_SOURCE_SWAPS
}

fn recurring_stall_requires_terminal_failure(
    decision: RecurringStallDecision,
    track: &Track,
    explicit: bool,
    settings: Option<&burrata_core::models::Settings>,
    is_radio: bool,
    seek_pending: bool,
) -> bool {
    decision == RecurringStallDecision::ReplaceSource
        && !is_radio
        && !seek_pending
        // An explicit video is refreshed in place rather than replaced or failed.
        && !explicit_youtube_video(track)
        && settings
            .is_some_and(|settings| !recovery_can_replace_source(2, explicit, track, settings))
}

fn seek_entry_is_current(state: &State, expected_entry: Option<&str>) -> bool {
    expected_entry
        .is_none_or(|entry| state.entries.get(state.index).map(String::as_str) == Some(entry))
}

fn record_seek_context(
    state: &mut State,
    id: Option<String>,
    received: Instant,
    client_started_at_ms: Option<u64>,
    click_to_ipc_ms: Option<u64>,
    command_bytes: Option<usize>,
) {
    state.last_buffering = None;
    state.seek_operation_id = id;
    state.seek_operation_received_at = Some(received);
    state.seek_client_started_at_ms = client_started_at_ms;
    state.seek_click_to_ipc_ms = click_to_ipc_ms;
    state.seek_command_bytes = command_bytes;
}

fn deferred_seek_status(status: &str, output_ready: bool) -> bool {
    matches!(status, "idle" | "ended") || status == "paused" && !output_ready
}

fn seek_ended_without_audio(state: &State, generation: u64) -> bool {
    state.generation == generation
        && state.status == "buffering"
        && state.pending_seek_generation == Some(generation)
}

fn finish_clean_eof(state: &mut State, generation: u64, seek_without_audio: bool) -> bool {
    if state.generation != generation
        || (state.status != "playing"
            && !(seek_without_audio && seek_ended_without_audio(state, generation)))
    {
        return false;
    }
    if seek_without_audio {
        state.clear_current_marker();
        // A seek past EOF has no first frame. Complete the queue occurrence,
        // but do not extend duration or claim decoded/consumed coverage.
        if state.duration > 0.0 {
            state.position = state.position.min(state.duration);
        }
        state.pending_seek_generation = None;
        state.seek_requested = None;
    } else if state.station.is_none() && state.end.is_none() {
        state.duration = state.position;
    }
    state.buffered_audio = None;
    state.failed_occurrence_ids.clear();
    true
}

fn defer_paused_seek(state: &mut State) {
    state.status = "paused".into();
    state.natural_queue_end = false;
    state.message = "Paused".into();
    state.pending_seek_generation = Some(state.generation);
    state.seek_requested = None;
    state.seek_first_audio_ms = None;
    state.seek_operation_first_audio_ms = None;
}

fn reset_seek_metrics_for_start(state: &mut State, resume: bool) {
    if !resume || state.seek_requested.is_none() {
        state.seek_requested = None;
        state.seek_first_audio_ms = None;
        state.seek_operation_first_audio_ms = None;
    }
}

fn startup_pcm_deadline(state: &State, generation: u64, absolute: Instant) -> Option<Instant> {
    if state.generation != generation
        || state.first_audio_ms.is_some()
        || state.seek_requested.is_some()
        || state.explicit_source
    {
        return None;
    }
    // Local preflight sets this marker only for an automatic missing download.
    // An owned transport refresh bypasses that preflight but retains the marker.
    let primary = state.startup_primary_deadline.get()?.into_std();
    Some(if state.startup_source_rescue || state.recovery > 0 {
        absolute
    } else {
        primary.min(absolute)
    })
}

fn restart_deadline(state: &State) -> Instant {
    state
        .seek_requested
        .map(|started| started + state.startup_budget)
        .or(state.recovery_deadline)
        .unwrap_or_else(|| {
            if state.first_audio_ms.is_some() {
                Instant::now() + state.startup_budget
            } else {
                state.request_started + state.startup_budget
            }
        })
}

// Explicit Resume starts a new bounded opportunity after the user interrupted
// startup. Automatic recovery never calls this helper and keeps its deadline.
fn arm_paused_startup_resume(state: &mut State, resumed_at: Instant) {
    if state.status == "paused" && !state.output_ready && state.first_audio_ms.is_none() {
        state.request_started = resumed_at;
        state.recovery_deadline = None;
    }
}

fn arm_native_stall_resume(state: &mut State, resumed_at: Instant, ready: bool) {
    if !has_native_stall_history(state) {
        return;
    }
    // A running decoder needs no extraction deadline. If it underruns again,
    // start the recovery budget at that failure, after the buffering grace.
    // A restarted decoder needs a fresh bounded opportunity immediately.
    state.recovery_deadline = (!ready).then(|| {
        resumed_at
            + if state.first_audio_ms.is_some() {
                state
                    .startup_budget
                    .max(burrata_core::playback_policy::RECOVERY_BUDGET)
            } else {
                state.startup_budget
            }
    });
    state.recovered_audio_since = ready.then_some((resumed_at, state.position));
    state.healthy_output_since = ready.then_some((resumed_at, state.position, state.seek_serial));
}

// Paused seeks defer decoder latency until Resume, while receipt latency still
// includes the user's paused interval. Only the matching generation may arm it.
fn arm_resumed_seek_metrics(state: &mut State, resumed_at: Instant) {
    if state.pending_seek_generation == Some(state.generation) && state.seek_requested.is_none() {
        state.seek_requested = Some(resumed_at);
    }
}

fn note_audio_started(state: &mut State) {
    state.last_local_storage_failure = None;
    state.last_source_failure = None;
    state.decoder_diagnostics = None;
    if let Some(started) = state.seek_requested.take() {
        let consumed_at = Instant::now();
        state.seek_first_audio_ms = Some(consumed_at.duration_since(started).as_millis() as u64);
        state.seek_operation_first_audio_ms = state
            .seek_operation_received_at
            .map(|received| consumed_at.duration_since(received).as_millis() as u64);
    }
}

fn native_operation_id() -> String {
    format!("native-{}", uuid::Uuid::new_v4())
}

fn native_decoder_diagnostic_payload(
    context: &NativeDecoderDiagnosticContext,
    phase: &str,
    outcome: Option<&str>,
    category: Option<&str>,
) -> Value {
    let mut details = json!({"generation": context.generation});
    if phase == "decoder_end" {
        details["durationMs"] = json!(context.decoder_started.elapsed().as_millis());
    }
    if let Some(outcome) = outcome {
        details["outcome"] = json!(outcome);
    }
    if let Some(category) = category {
        details["category"] = json!(category);
    }
    json!({
        "resolutionId":context.resolution_id,
        "nativeOperationId":context.native_operation_id,
        "atUnixMs":chrono::Utc::now().timestamp_millis(),
        "elapsedMs":context.request_started.elapsed().as_millis(),
        "phase":phase,
        "provider":context.provider,
        "details":details,
    })
}

fn record_native_decoder_diagnostic(
    context: &NativeDecoderDiagnosticContext,
    phase: &str,
    outcome: Option<&str>,
    category: Option<&str>,
) {
    if burrata_providers::playback_diagnostics::is_enabled() {
        burrata_providers::playback_diagnostics::record_safe_event(
            native_decoder_diagnostic_payload(context, phase, outcome, category),
        );
    }
}

fn ensure_command_operation_id(id: Option<String>, action: &str) -> Option<String> {
    match action {
        "play" | "select" | "seek" | "next" | "previous" => {
            Some(id.unwrap_or_else(native_operation_id))
        }
        _ => id,
    }
}

fn parse_operation_id(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let id = value
        .as_str()
        .ok_or("Playback operation ID must be a string")?;
    if id.is_empty()
        || id.len() > 80
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
    {
        return Err("Playback operation ID has invalid format".into());
    }
    Ok(Some(id.to_owned()))
}

fn parse_client_started_at_ms(value: Option<&Value>) -> Result<Option<u64>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let timestamp = value
        .as_f64()
        .filter(|timestamp| timestamp.is_finite() && *timestamp >= 0.)
        .ok_or("Playback clientStartedAtMs must be a nonnegative timestamp")?;
    Ok(Some(timestamp.min(u64::MAX as f64).round() as u64))
}

fn system_time_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or_default()
}

fn finish_external_queued_owner(state: &mut State, action: &str) {
    if !crate::queued_playback::native_command_preserves_root(action) {
        state.queued_operation_id = None;
    }
    if !matches!(action, "seek" | "volume") {
        state.queued_intent_epoch = state.queued_intent_epoch.wrapping_add(1);
    }
}
fn note_startup_source_ready(state: &mut State, ready_at: Instant) {
    // Reopening a stream after initial audio must not rewrite the completed
    // startup timeline. A new operation still has its own independent clock.
    if state.first_audio_ms.is_none() {
        state.source_ready_ms = Some(
            ready_at
                .saturating_duration_since(state.request_started)
                .as_millis() as u64,
        );
    }
    if state.operation_first_audio_ms.is_none() {
        state.operation_source_ready_ms = state
            .operation_received_at
            .map(|received_at| ready_at.saturating_duration_since(received_at).as_millis() as u64);
    }
}

fn begin_operation(
    state: &mut State,
    id: Option<&str>,
    kind: &str,
    received_at: Instant,
    client_started_at_ms: Option<u64>,
    click_to_ipc_ms: Option<u64>,
    command_bytes: Option<usize>,
) {
    state.operation_id = Some(id.map(str::to_owned).unwrap_or_else(native_operation_id));
    state.startup_source_rescue = false;
    state.startup_rescue_generation = None;
    state.startup_primary_deadline = Default::default();
    state.recorded_acquisition_attempted = Default::default();
    state.startup_failed_sources.clear();
    state.failure_skip_origin = None;
    state.operation_kind = Some(kind.to_owned());
    state.operation_received_at = Some(received_at);
    state.operation_client_started_at_ms = client_started_at_ms;
    state.operation_click_to_ipc_ms = click_to_ipc_ms;
    state.operation_command_bytes = command_bytes;
    state.operation_source_ready_ms = None;
    state.playback_startup_evidence = Default::default();
    state.operation_first_audio_ms = None;
}

fn startup_source_failure_snapshot(state: &State, track: &Track, error: &str) -> Value {
    use burrata_core::playback_failure::FailureCategory;
    let mut snapshot = source_failure_snapshot(track, error);
    let evidence = state.playback_startup_evidence;
    if state.first_audio_ms.is_none() {
        if evidence.ai_matching_unavailable {
            snapshot["aiMatchingUnavailable"] = json!(true);
        }
        if let Some(message) =
            evidence.terminal_message(error, Instant::now() >= restart_deadline(state))
        {
            snapshot["terminalMessage"] = json!(message);
        }
        if evidence.missing_download {
            snapshot["missingDownloadWithoutVerifiedSource"] = json!(
                !evidence.verified_stream
                    && matches!(
                        burrata_core::playback_failure::classify(error).category,
                        FailureCategory::NoMatch | FailureCategory::RecordingIdentityMismatch
                    )
            );
        }
    }
    snapshot
}

#[cfg(test)]
#[test]
fn startup_snapshot_preserves_failure_policy_and_reports_missing_download_evidence() {
    let track = Track::default();
    let mut state = State::default();
    state.playback_startup_evidence.missing_download = true;
    state.playback_startup_evidence.include(
        burrata_core::playback_failure::PlaybackStartupEvidence {
            ai_matching_unavailable: true,
            ..Default::default()
        },
    );
    let no_match = burrata_providers::playback_sources::SOURCE_IDENTITY_REJECTED;
    let snapshot = startup_source_failure_snapshot(&state, &track, no_match);
    assert_eq!(snapshot["reason"], no_match);
    assert_eq!(snapshot["aiMatchingUnavailable"], true);
    assert_eq!(snapshot["missingDownloadWithoutVerifiedSource"], true);
    let snapshot = startup_source_failure_snapshot(&state, &track, "yt-dlp operation timed out");
    assert_eq!(snapshot["missingDownloadWithoutVerifiedSource"], false);
    state.playback_startup_evidence.verified_stream = true;
    let snapshot = startup_source_failure_snapshot(&state, &track, no_match);
    assert_eq!(snapshot["missingDownloadWithoutVerifiedSource"], false);
}

fn source_failure_snapshot(track: &Track, reason: &str) -> Value {
    json!({
        "trackId": safe_failure_identity(&track.id),
        "provider": safe_failure_identity(&track.provider),
        "providerId": safe_failure_identity(&track.provider_id),
        "title": safe_failure_text(&track.title, 160),
        "artist": safe_failure_text(&track.artist, 160),
        "version": track.version.as_deref().map(|value| safe_failure_text(value, 120)),
        "durationSeconds": track.duration_seconds,
        "reason": safe_failure_text(reason, 250),
        "needsYtDlpUpdate": failure_needs_ytdlp_update(reason),
        "playAnyway": burrata_providers::playback_sources::play_anyway_offer(&track.id),
        "albumSources": burrata_providers::album_fallback::left_to_the_user(&track.id),
    })
}

/// The failure is an outdated-extractor signature, or an extraction-class
/// failure while the rolling detector currently suspects an outdated yt-dlp.
pub fn failure_needs_ytdlp_update(reason: &str) -> bool {
    use burrata_core::{playback_failure, ytdlp_health};
    playback_failure::needs_ytdlp_update(reason)
        || (ytdlp_health::suspect_outdated()
            && ytdlp_health::is_extraction_class(
                playback_failure::classify(reason).category,
                reason,
            ))
}

pub fn safe_failure_identity(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty()
        || value.len() > 200
        || value.contains('/')
        || value.contains('\\')
        || value.contains('=')
        || value.contains('?')
        || value.contains('#')
        || ["http:", "https:", "ftp:", "file:"]
            .iter()
            .any(|scheme| value.to_ascii_lowercase().contains(scheme))
        || value.chars().any(char::is_control)
    {
        return None;
    }
    Some(value.to_owned())
}

pub const MAX_RECENT_TRACK_FAILURES: usize = 64;

pub fn track_failure_category(reason: &str) -> &'static str {
    match reason {
        burrata_providers::playback_sources::SOURCE_NO_RESULTS => return "no_audio_results",
        burrata_providers::playback_sources::SOURCE_IDENTITY_REJECTED
        | burrata_providers::playback_sources::SOURCE_MISSING_DURATION => {
            return "recording_identity_unverified";
        }
        _ => {}
    }
    let message = reason.to_ascii_lowercase();
    let no_match = "no playable audio match was found";
    if message.strip_prefix(no_match).is_some_and(|tail| {
        tail.is_empty()
            || tail.starts_with(" for ")
            || tail.starts_with('.')
            || tail.starts_with(':')
    }) {
        "no_playable_match"
    } else if matches!(
        message.as_str(),
        "the resolved audio source identity does not match this recording"
            | "source identity changed during audio resolution; select it again"
            | "source identity changed during inspection; select it again"
    ) {
        "source_identity_mismatch"
    } else if message == "this source has no supported audio stream"
        || reason == burrata_core::playback_failure::SOULSEEK_DOWNLOAD_REQUIRED
    {
        "unsupported_audio_stream"
    } else {
        "failed_with_reason"
    }
}

fn record_track_failure(state: &mut State, generation: u64, reason: &str, outcome: &str) {
    if state.generation != generation
        || !["resolving", "buffering", "playing"].contains(&state.status.as_str())
        || !should_skip_exhausted_failure(reason)
        || state.cancel.as_ref().is_some_and(|cancel| *cancel.borrow())
    {
        return;
    }
    let (Some(track), Some(entry)) = (state.track(), state.entries.get(state.index)) else {
        return;
    };
    let Some(entry_id) = safe_failure_identity(entry) else {
        return;
    };
    if state
        .recent_track_failures
        .iter()
        .any(|failure| failure["generation"] == generation && failure["entryId"] == entry_id)
    {
        return;
    }
    let mut failure = source_failure_snapshot(track, reason);
    failure["queueRevision"] = json!(state.queue_revision);
    failure["generation"] = json!(generation);
    failure["operationId"] = json!(state
        .queued_operation_id
        .as_deref()
        .or(state.operation_id.as_deref())
        .and_then(safe_failure_identity));
    failure["entryId"] = json!(entry_id);
    failure["outcome"] = json!(outcome);
    failure["category"] = json!(track_failure_category(reason));
    if state.recent_track_failures.len() == MAX_RECENT_TRACK_FAILURES {
        state.recent_track_failures.remove(0);
    }
    state.recent_track_failures.push(failure);
}

pub use crate::failure_text::safe_failure_text;

fn reset_failed_resume_diagnostics(state: &mut State) {
    state.recovery_deadline = None;
    state.startup_source_rescue = false;
    state.startup_rescue_generation = None;
    state.recorded_acquisition_attempted = Default::default();
    state.startup_primary_deadline = Default::default();
    state.startup_failed_sources.clear();
    state.recovered_audio_since = None;
    state.healthy_output_since = None;
    state.recovery = 0;
    state.first_audio_ms = None;
    state.source_ready_ms = None;
    state.seek_requested = None;
    state.seek_first_audio_ms = None;
    state.seek_operation_first_audio_ms = None;
    state.buffering_count = 0;
    state.request_started = Instant::now();
}

fn ended_prematurely(state: &State) -> bool {
    state.station.is_some()
        || !state.output_ready
        // A finite HTTP decoder can return EOF for a truncated response. Use
        // the decoder's duration and allow for padding and inaccurate timing.
        || (state.steady_http_stream
            && state.duration_verified
            && match state.end {
                Some(end) => burrata_core::playback_policy::chapter_ended_early(
                    state.offset + state.position,
                    end,
                ),
                None => burrata_core::playback_policy::recording_ended_early(state.position, state.duration),
            })
}

fn failed_track_next_index(
    state: &mut State,
    generation: u64,
    message: &str,
) -> Result<Option<usize>, ()> {
    if !should_skip_failed_track(message) {
        return Err(());
    }
    failed_track_next_index_exhausted(state, generation, message)
}

fn failed_track_next_index_exhausted(
    state: &mut State,
    generation: u64,
    message: &str,
) -> Result<Option<usize>, ()> {
    if state.generation != generation
        || !["resolving", "buffering", "playing"].contains(&state.status.as_str())
        || !should_skip_exhausted_failure(message)
        // A transport failure cannot finish an occurrence that has started.
        || state.first_audio_ms.is_some()
        || state.recorded
        || state.station.is_some()
        || state.current_unsaved()
        || state.cancel.as_ref().is_some_and(|cancel| *cancel.borrow())
        || state.queue.is_empty()
        || state.index >= state.queue.len()
        || state.entries.len() != state.queue.len()
    {
        return Err(());
    }
    failed_track_successor(state)
}

/// The next occurrence after a failed one. Temporary stations are passed over as if they had
/// failed too, and then forgotten again.
fn failed_track_successor(state: &mut State) -> Result<Option<usize>, ()> {
    let stations: Vec<String> = state
        .entries
        .iter()
        .zip(&state.queue)
        .filter(|(_, row)| state.unsaved(row))
        .map(|(entry, _)| entry.clone())
        .filter(|entry| !state.failed_occurrence_ids.contains(entry))
        .collect();
    state.failed_occurrence_ids.extend(stations.iter().cloned());
    let next = failed_track_traversal::next_unfailed_occurrence(
        &state.entries,
        state.index,
        &state.repeat,
        &mut state.failed_occurrence_ids,
    );
    for entry in &stations {
        state.failed_occurrence_ids.remove(entry);
    }
    next
}

fn is_cropped_chapter_asset(track: &Track, asset: &burrata_core::models::LocalAsset) -> bool {
    track.provider == "chapter" && asset.track.id == track.id && asset.processing == "excerpt"
}

fn source_bounds_for_asset(
    track: &Track,
    asset: Option<&burrata_core::models::LocalAsset>,
) -> (f64, Option<f64>) {
    source_bounds_for_track(
        track,
        asset.is_some_and(|asset| is_cropped_chapter_asset(track, asset)),
    )
}

fn source_bounds_for_track(track: &Track, cropped_excerpt: bool) -> (f64, Option<f64>) {
    match track.playback_range.as_ref() {
        Some(range) if cropped_excerpt && track.provider == "chapter" => {
            (0., Some(range.end_time - range.start_time))
        }
        Some(range) => (range.start_time, Some(range.end_time)),
        None => (0., None),
    }
}

// Replacing the upcoming queue may retain the active decoder. Its selected
// audition source must follow that retained playback onto the new occurrence.
fn replace_queued_tracks(state: &mut State, tracks: Vec<Track>, preserve_current: bool) {
    let retained = preserve_current
        && state
            .track()
            .is_some_and(|current| tracks.first().is_some_and(|next| next.id == current.id));
    // A temporary station's row is the server's: a client's copy, which may have lost the mark,
    // neither replaces it nor takes its place as an occurrence.
    let station_row =
        (retained && state.track().is_some_and(directory_radio::temporary)).then(|| {
            (
                state.queue[state.index].clone(),
                state.entries[state.index].clone(),
            )
        });
    let preserve_preview = retained
        && state.preview_source_entry.is_some()
        && state.preview_source_entry.as_ref() == state.entries.get(state.index);
    if !retained {
        // The new selection is unloaded. Decoder and operation fields must not
        // describe the discarded occurrence or make Resume reuse its ID.
        reset_failed_resume_diagnostics(state);
        state.decoder_diagnostics = None;
        state.native_decoder_diagnostic = None;
        state.operation_id = None;
        state.operation_kind = None;
        state.operation_received_at = None;
        state.operation_client_started_at_ms = None;
        state.operation_click_to_ipc_ms = None;
        state.operation_command_bytes = None;
        state.operation_source_ready_ms = None;
        state.operation_first_audio_ms = None;
        state.seek_operation_id = None;
        state.seek_operation_received_at = None;
        state.seek_client_started_at_ms = None;
        state.seek_click_to_ipc_ms = None;
        state.seek_command_bytes = None;
    }
    state.pause_after_entry_id = None;
    state.queue = tracks;
    state.entries = state
        .queue
        .iter()
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect();
    if let Some((row, entry)) = station_row {
        state.queue[0] = row;
        state.entries[0] = entry;
    }
    state.index = 0;
    state.unshuffled_entries = state.shuffle.then(|| state.entries.clone());
    state.preview_source_entry = preserve_preview.then(|| state.entries[0].clone());
}

// A new play request must honor the existing shuffle preference, just as the
// WebView engine does. Keep the selected occurrence and its preceding history.
//
// Starting a list replaces only its context. Occurrences the user queued that
// have not played yet stay "Next up": they follow the selected track, before
// the new context continues. A replacement that discards several upcoming
// occurrences keeps the previous queue for one Undo.
fn replace_play_queue(state: &mut State, tracks: Vec<Track>, index: usize) {
    replace_play_queue_with_sources(state, tracks, index, &[]);
}

fn replace_play_queue_with_sources(
    state: &mut State,
    tracks: Vec<Track>,
    index: usize,
    sources: &[Option<QueueSource>],
) {
    let kept = upcoming_user_queued(state);
    let undo = replaced_queue_undo(state, &tracks, &kept);
    let context_entries = tracks
        .iter()
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect::<Vec<_>>();
    let split = (index + 1).min(tracks.len());
    let mut queue = tracks;
    let mut entries = context_entries;
    let kept_count = kept.len();
    let (kept_tracks, kept_entries): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
    queue.splice(split..split, kept_tracks);
    entries.splice(split..split, kept_entries.iter().cloned());
    // Bind before the shuffle reorders entries; mark_queue_changed below drops
    // the replaced occurrences' sources.
    let context_sources: HashMap<String, QueueSource> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            if i >= split && i < split + kept_count {
                return None;
            }
            let context_index = if i < split { i } else { i - kept_count };
            sources
                .get(context_index)
                .cloned()
                .flatten()
                .map(|source| (entry.clone(), source))
        })
        .collect();
    state.queue = queue;
    state.pause_after_entry_id = None;
    state.entries = entries;
    state.index = index;
    state.user_queued_entries = kept_entries.into_iter().collect();
    state.queue_sources.extend(context_sources);
    state.queue_undo = undo;
    state.queue_addition_undo = None;
    state.unshuffled_entries = state.shuffle.then(|| state.entries.clone());
    if state.shuffle {
        // "Next up" keeps its order; only the context is shuffled.
        shuffle_upcoming_from(state, split + kept_count);
    }
    mark_queue_changed(state);
}

/// Unplayed user-queued occurrences after the current one, in queue order.
fn upcoming_user_queued(state: &State) -> Vec<(Track, String)> {
    if state.queue.is_empty() || state.station.is_some() {
        return Vec::new();
    }
    let start = (state.index + 1).min(state.queue.len());
    state.queue[start..]
        .iter()
        .zip(&state.entries[start..])
        .filter(|(_, entry)| state.user_queued_entries.contains(*entry))
        .map(|(track, entry)| (track.clone(), entry.clone()))
        .collect()
}

/// The Undo record for a replacement that drops at least
/// `QUEUE_UNDO_MIN_DROPPED` upcoming occurrences. An occurrence whose
/// recording is still in the new queue is not counted as dropped.
fn replaced_queue_undo(
    state: &State,
    tracks: &[Track],
    kept: &[(Track, String)],
) -> Option<QueueUndo> {
    let dropped = replaced_queue_dropped(state, tracks, kept);
    (dropped >= QUEUE_UNDO_MIN_DROPPED)
        .then(|| capture_queue_record(state, dropped))
        .filter(|record| !record.queue.is_empty())
}

fn replaced_queue_dropped(state: &State, tracks: &[Track], kept: &[(Track, String)]) -> usize {
    if state.queue.is_empty() || state.status == "ended" {
        return 0;
    }
    let start = (state.index + 1).min(state.queue.len());
    let kept_entries: HashSet<&str> = kept.iter().map(|(_, entry)| entry.as_str()).collect();
    let mut available: HashMap<&str, usize> = HashMap::new();
    for track in tracks {
        *available.entry(track.id.as_str()).or_default() += 1;
    }
    let mut dropped = 0;
    for (track, entry) in state.queue[start..].iter().zip(&state.entries[start..]) {
        if kept_entries.contains(entry.as_str()) {
            continue;
        }
        match available.get_mut(track.id.as_str()) {
            Some(count) if *count > 0 => *count -= 1,
            _ => dropped += 1,
        }
    }
    dropped
}

/// Copy the whole queue, its occurrence IDs, provenance-bearing track objects,
/// Next up membership, current index and position.
/// Temporary stations are left out: neither undo nor a snapshot can bring one back.
fn capture_queue_record(state: &State, dropped: usize) -> QueueUndo {
    let mut record = QueueUndo {
        token: uuid::Uuid::new_v4().to_string(),
        created_at: Instant::now(),
        dropped,
        queue: state
            .queue
            .iter()
            .zip(&state.entries)
            .map(|(track, entry)| {
                if state.view_manifests.contains_key(entry) {
                    QueueRecordTrack::View(track.id.clone())
                } else {
                    QueueRecordTrack::Inline(Box::new(track.clone()))
                }
            })
            .collect(),
        view_manifests: state.view_manifests.clone(),
        view_leases: state.view_leases.clone(),
        entries: state.entries.clone(),
        unshuffled_entries: state.unshuffled_entries.clone(),
        loudness_queue_contexts: state.loudness_queue_contexts.clone(),
        user_queued_entries: state.user_queued_entries.clone(),
        queue_sources: state.queue_sources.clone(),
        queue_context_name: state.queue_context_name.clone(),
        index: state.index,
        position: state.position,
    };
    let kept: Vec<bool> = state
        .queue
        .iter()
        .map(|track| !directory_radio::temporary(track))
        .collect();
    if kept.iter().all(|kept| *kept) {
        return record;
    }
    let mut keep = kept.iter();
    record.queue.retain(|_| *keep.next().unwrap_or(&false));
    let mut keep = kept.iter();
    record.entries.retain(|_| *keep.next().unwrap_or(&false));
    if let Some(order) = &mut record.unshuffled_entries {
        order.retain(|entry| record.entries.contains(entry));
    }
    let before = kept.iter().take(state.index).filter(|kept| **kept).count();
    record.index = before.min(record.queue.len().saturating_sub(1));
    if !kept.get(state.index).copied().unwrap_or(false) {
        record.position = 0.;
    }
    record
}

fn hydrate_queue_record_track<'a>(
    record: &'a mut QueueUndo,
    store: &Store,
    index: usize,
) -> Result<&'a Track, String> {
    record.queue[index].hydrate(store, record.view_manifests.get(&record.entries[index]))
}

/// Save the current queue as a reusable snapshot and describe it.
fn take_queue_snapshot(state: &mut State) -> Result<Value, String> {
    if state.queue.is_empty() {
        return Err("The queue is empty; there is nothing to snapshot".into());
    }
    if state.queue.iter().all(directory_radio::temporary) {
        return Err("A temporary station is not saved in snapshots.".into());
    }
    check_view_record_budget(state)?;
    if retained_view_snapshot_bytes(state).saturating_add(active_view_record_bytes(state))
        > MAX_VIEW_RECORD_BYTES
    {
        return Err("The saved queue snapshots use the playback memory limit".into());
    }
    let snapshot = QueueSnapshot {
        id: uuid::Uuid::new_v4().to_string(),
        created_at_ms: system_time_ms(),
        paused: !matches!(state.status.as_str(), "playing" | "buffering" | "resolving"),
        shuffle: state.shuffle,
        repeat: state.repeat.clone(),
        record: capture_queue_record(state, 0),
    };
    let value = json!({
        "snapshotId": snapshot.id,
        "queueTotal": snapshot.record.queue.len(),
        "currentIndex": snapshot.record.index,
        "position": snapshot.record.position,
        "paused": snapshot.paused,
        "createdAt": snapshot.created_at_ms,
    });
    state.queue_snapshots.push(snapshot);
    while state.queue_snapshots.len() > MAX_QUEUE_SNAPSHOTS {
        state.queue_snapshots.remove(0);
    }
    Ok(value)
}

fn check_queue_snapshot(state: &State, id: &str) -> Result<(), String> {
    state
        .queue_snapshots
        .iter()
        .any(|snapshot| snapshot.id == id)
        .then_some(())
        .ok_or_else(|| "Unknown queue snapshot".to_string())
}

/// Replace the queue with a snapshot (which stays available) and make the
/// replaced queue undoable. Returns the position and whether to stay paused.
fn restore_queue_snapshot_state(
    state: &mut State,
    store: &Store,
    id: &str,
    resume: Option<bool>,
) -> Result<(f64, bool), String> {
    check_queue_snapshot(state, id)?;
    check_view_record_budget(state)?;
    let mut snapshot = state
        .queue_snapshots
        .iter()
        .find(|snapshot| snapshot.id == id)
        .cloned()
        .ok_or("Unknown queue snapshot")?;
    let record = &mut snapshot.record;
    // Snapshot records retain identities. Load the selected row and the row
    // that may become current at a natural end before replacing live state.
    let index = record.index;
    let position = record.position;
    let track = hydrate_queue_record_track(record, store, index)?;
    if restored_track_is_at_end(track, position) {
        if let Some(next) = queue_next(record.queue.len(), index, &snapshot.repeat, 1, true)
            .filter(|&next| next != index)
        {
            hydrate_queue_record_track(record, store, next)?;
        }
    }
    let undo = (!state.queue.is_empty()).then(|| {
        let dropped = state.queue.len().saturating_sub(state.index + 1);
        capture_queue_record(state, dropped)
    });
    state.queue_undo = undo.filter(|record| !record.queue.is_empty());
    state.queue_addition_undo = None;
    state.shuffle = snapshot.shuffle;
    state.repeat = snapshot.repeat.clone();
    let position = apply_queue_record(state, snapshot.record);
    let paused = resume.map_or(snapshot.paused, |resume| !resume);
    Ok((position, paused))
}

/// Remove remaining occurrences of the last explicit batch without restarting playback.
fn undo_queue_addition(state: &mut State, token: &str) -> Result<bool, String> {
    let Some(undo) = state.queue_addition_undo.as_ref() else {
        return Ok(false);
    };
    if undo.token != token || undo.created_at.elapsed() >= QUEUE_UNDO_TTL {
        return Err("This queue change can no longer be undone".into());
    }
    // The output can claim the fade before its start event reaches queue state.
    // Preserve the token and queue until that handoff finishes.
    if state
        .manual_fade
        .as_ref()
        .is_some_and(|request| request.claimed.swap(true, Ordering::AcqRel))
    {
        return Err(
            "Wait for the current playback transition before undoing the queue change".into(),
        );
    }
    let keep_current = !matches!(state.status.as_str(), "idle" | "stopped");
    let indices: Vec<usize> = state
        .entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let in_crossfade = state
                .crossfade_transition
                .as_ref()
                .is_some_and(|fade| entry == &fade.from_entry || entry == &fade.to_entry);
            (undo.entries.contains(entry)
                && !in_crossfade
                && (index != state.index || !keep_current))
                .then_some(index)
        })
        .collect();
    if indices.contains(&state.index) {
        refuse_exposing_station(state, &indices)?;
    }
    cancel_pending_manual_fade(state);
    if indices.contains(&state.index) {
        remove_idle_occurrences(state, &indices)?;
    } else {
        remove_queue_occurrences(state, &indices, None)?;
    }
    state.queue_addition_undo = None;
    Ok(true)
}

/// Reject stale replacement tokens before touching active playback.
fn check_queue_replacement_undo(state: &State, token: &str) -> Result<(), String> {
    let undo = state
        .queue_undo
        .as_ref()
        .filter(|undo| undo.created_at.elapsed() < QUEUE_UNDO_TTL)
        .ok_or("There is no queue change to undo")?;
    if undo.token != token {
        return Err("This queue change can no longer be undone".into());
    }
    Ok(())
}

/// Restore the replaced queue at its previous occurrence and position.
fn restore_queue_undo(state: &mut State, store: &Store, token: &str) -> Result<f64, String> {
    check_queue_replacement_undo(state, token)?;
    if let Some(undo) = state.queue_undo.as_mut() {
        let index = undo.index;
        hydrate_queue_record_track(undo, store, index)?;
    }
    let undo = state
        .queue_undo
        .take()
        .ok_or("There is no queue change to undo")?;
    Ok(apply_queue_record(state, undo))
}

/// Put a saved queue record into the state; returns its position.
fn apply_queue_record(state: &mut State, undo: QueueUndo) -> f64 {
    state.queue = undo
        .queue
        .into_iter()
        .map(QueueRecordTrack::into_track)
        .collect();
    state.view_manifests = undo.view_manifests;
    state.view_leases = undo.view_leases;
    state.entries = undo.entries;
    state.hydrated_view_entries = state
        .entries
        .iter()
        .zip(&state.queue)
        .filter(|(entry, track)| {
            state.view_manifests.contains_key(*entry) && !track.provider.is_empty()
        })
        .map(|(entry, _)| entry.clone())
        .collect();
    state.unshuffled_entries = undo.unshuffled_entries.filter(|_| state.shuffle);
    state.loudness_queue_contexts = undo.loudness_queue_contexts;
    state.user_queued_entries = undo.user_queued_entries;
    state.queue_sources = undo.queue_sources;
    state.queue_context_name = undo.queue_context_name;
    state.index = undo.index.min(state.queue.len().saturating_sub(1));
    state.position = undo.position;
    state.preview_source_entry = None;
    clear_playback_failures(state);
    state.recovery = 0;
    mark_queue_changed(state);
    undo.position
}

/// Insert queue additions; returns the first inserted position.
fn insert_queue_tracks(
    state: &mut State,
    tracks: Vec<Track>,
    mode: &str,
    user_queued: bool,
) -> usize {
    let at = if user_queued {
        user_queued_insertion_index(state, mode)
    } else if mode == "next" && !state.queue.is_empty() {
        state.index + 1
    } else {
        state.queue.len()
    };
    let count = tracks.len();
    for (offset, track) in tracks.into_iter().enumerate() {
        let entry = uuid::Uuid::new_v4().to_string();
        if user_queued {
            state.user_queued_entries.insert(entry.clone());
        }
        state.queue.insert(at + offset, track);
        state.entries.insert(at + offset, entry);
    }
    let mid_queue = at + count < state.queue.len();
    remember_shuffle_insertions(
        state,
        at,
        count,
        mode == "next" || (user_queued && mid_queue),
    );
    at
}

/// Where a user-queued insertion goes: "next" at the top of "Next up",
/// "append" after the last unplayed user-queued occurrence that directly
/// follows the current one.
fn user_queued_insertion_index(state: &State, mode: &str) -> usize {
    if state.queue.is_empty() {
        return 0;
    }
    let mut at = state.index + 1;
    if mode == "append" {
        while at < state.entries.len() && state.user_queued_entries.contains(&state.entries[at]) {
            at += 1;
        }
    }
    at.min(state.queue.len())
}

fn shuffle_upcoming(state: &mut State) {
    let start = state.index + 1;
    shuffle_upcoming_from(state, start);
}

fn shuffle_upcoming_from(state: &mut State, start: usize) {
    for i in (start + 1..state.queue.len()).rev() {
        let bytes = *uuid::Uuid::new_v4().as_bytes();
        let random = u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
        let j = start + random % (i - start + 1);
        state.queue.swap(i, j);
        state.entries.swap(i, j);
    }
}

fn remember_shuffle_insertions(state: &mut State, at: usize, len: usize, play_next: bool) {
    let Some(order) = &mut state.unshuffled_entries else {
        return;
    };
    let end = at + len;
    let index = if play_next {
        let trailing: HashSet<&str> = state.entries[end..].iter().map(String::as_str).collect();
        order
            .iter()
            .position(|id| trailing.contains(id.as_str()))
            .unwrap_or(order.len())
    } else {
        order.len()
    };
    order.splice(index..index, state.entries[at..end].iter().cloned());
}

fn set_queue_shuffle(state: &mut State, enabled: bool) {
    if enabled == state.shuffle {
        return;
    }
    state.shuffle = enabled;
    if enabled {
        state.unshuffled_entries = Some(state.entries.clone());
        shuffle_upcoming(state);
    } else if let Some(order) = state.unshuffled_entries.take() {
        let rank: HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let start = (state.index + 1).min(state.queue.len());
        let mut upcoming = state
            .queue
            .drain(start..)
            .zip(state.entries.drain(start..))
            .collect::<Vec<_>>();
        upcoming.sort_by_key(|(_, id)| rank.get(id.as_str()).copied().unwrap_or(usize::MAX));
        let (tracks, entries): (Vec<_>, Vec<_>) = upcoming.into_iter().unzip();
        state.queue.extend(tracks);
        state.entries.extend(entries);
    } else {
        // Queues already shuffled by older versions have no saved original order.
        return;
    }
    mark_queue_changed(state);
}

#[cfg(test)]
mod tests {
    #[test]
    fn preload_retry_waits_for_ten_seconds_remaining_and_skips_without_budget() {
        assert_eq!(preload_retry_decision(Some(25.0), 25.0), PreloadRetry::Wait);
        assert_eq!(preload_retry_decision(Some(10.0), 10.0), PreloadRetry::Now);
        assert_eq!(preload_retry_decision(Some(9.0), 9.0), PreloadRetry::Now);
        assert_eq!(preload_retry_decision(None, 20.0), PreloadRetry::Now);
        assert_eq!(preload_retry_decision(Some(2.5), 2.5), PreloadRetry::Skip);
        assert_eq!(preload_retry_decision(Some(25.0), 1.0), PreloadRetry::Skip);
    }

    #[test]
    fn only_transient_preload_failures_are_retried() {
        assert!(preload_failure_is_transient("Audio lookup timed out"));
        assert!(!preload_failure_is_transient("Cancelled"));
        assert!(!preload_failure_is_transient(
            "Verified source identity mismatch"
        ));
    }

    #[test]
    fn seeks_far_past_the_end_are_refused_but_estimate_slack_is_allowed() {
        assert!(super::seek_clearly_past_end(235., 9999.));
        assert!(!super::seek_clearly_past_end(235., 250.));
        assert!(!super::seek_clearly_past_end(0., 9999.));
        assert!(super::seek_clearly_past_end(3000., 3400.));
        assert!(!super::seek_clearly_past_end(3000., 3250.));
    }
    #[test]
    fn next_preparation_is_exposed_only_for_the_playing_generation() {
        let mut state = super::State::default();
        state.generation = 4;
        assert!(state.snapshot(true, false)["nextPreparation"].is_null());
        state.next_preparation = Some(super::NextPreparationInfo {
            generation: 4,
            entry: "entry-b".into(),
            track_id: "track-b".into(),
            status: "ready",
            source: Some(serde_json::json!({"provider":"youtube","id":"youtube:abc"})),
            ready_at_ms: Some(1234),
            failure_reason: None,
        });
        let snapshot = state.snapshot(true, false);
        assert_eq!(snapshot["nextPreparation"]["trackId"], "track-b");
        assert_eq!(snapshot["nextPreparation"]["status"], "ready");
        assert_eq!(snapshot["nextPreparation"]["source"]["provider"], "youtube");
        assert_eq!(snapshot["nextPreparation"]["readyAt"], 1234);
        state.generation = 5;
        assert!(state.snapshot(true, false)["nextPreparation"].is_null());
    }

    #[test]
    fn soft_next_track_selection_stages_a_new_queue_until_the_target_starts() {
        let track = |id: &str| Track {
            id: id.into(),
            ..Track::default()
        };
        let (cancel, _) = watch::channel(false);
        let claimed = Arc::new(AtomicBool::new(false));
        let mut state = State {
            status: "playing".into(),
            shuffle: true,
            queue: vec![track("outgoing")],
            entries: vec!["outgoing-entry".into()],
            preload_cancel: Some(cancel.clone()),
            manual_fade: Some(PendingManualFade {
                index: 1,
                entry: "selected-entry".into(),
                seconds: 5,
                preparation: PreloadResolution::ManualSelection {
                    startup_deadline: tokio::time::Instant::now() + Duration::from_secs(20),
                    soft_deadline: tokio::time::Instant::now() + Duration::from_secs(4),
                },
                claimed: claimed.clone(),
                replacement: Some(PlaybackSelection {
                    manifest_id: None,
                    manifest_lease: None,
                    manifest_shuffle: false,
                    tracks: vec![track("first"), track("selected"), track("following")],
                    candidate: None,
                    album_context: None,
                    context_name: None,
                    sources: Vec::new(),
                }),
            }),
            ..State::default()
        };
        let owner = PreloadPreparationOwner {
            generation: state.generation,
            index: 1,
            entry: "selected-entry".into(),
            cancel,
        };
        assert_eq!(state.track().unwrap().id, "outgoing");
        assert!(preload_preparation_is_current(&state, &owner));
        assert_eq!(
            state.snapshot(true, false)["pendingSelectionTrackId"],
            "selected"
        );

        let selection = state.manual_fade.take().unwrap();
        selection.activate(&mut state);
        assert_eq!(state.track().unwrap().id, "selected");
        assert!(state.snapshot(true, false)["pendingSelectionTrackId"].is_null());
        assert_eq!(state.entries[state.index], "selected-entry");
        assert_eq!(
            state.unshuffled_entries.as_ref().unwrap()[1],
            "selected-entry"
        );
        assert_eq!(state.queue[state.index + 1].id, "following");
        assert!(claimed.load(Ordering::Acquire));
    }

    #[test]
    fn local_decoder_termination_can_restart_but_keeps_recovery_limits_and_device_failures() {
        let mut state = State::default();
        state.first_audio_ms = Some(10);
        state.quality = json!({"sourceKind":"localAsset"});
        let message = "ffmpeg exited with status signal: 9 (SIGKILL):";
        assert!(can_retry_failed_stream_at_stage(&state, message, true));
        assert!(!can_retry_failed_stream_at_stage(&state, message, false));
        assert!(!can_retry_failed_stream_at_stage(
            &state,
            "audio output device disconnected",
            true
        ));
        assert!(!can_retry_failed_stream_at_stage(
            &state,
            "ffmpeg exited with status exit status: 1: invalid data",
            true
        ));
        state.recovery = burrata_core::playback_policy::MAX_RECOVERY_ATTEMPTS;
        assert!(!can_retry_failed_stream_at_stage(&state, message, true));
        state.recovery = 0;
        state.first_audio_ms = None;
        assert!(!can_retry_failed_stream_at_stage(&state, message, true));
    }
    #[test]
    fn clean_seek_eof_finishes_buffering_without_extending_duration_or_claiming_first_audio() {
        let mut state = State::default();
        state.generation = 7;
        state.status = "buffering".into();
        state.pending_seek_generation = Some(7);
        state.position = 30.;
        state.duration = 24.;
        assert!(seek_ended_without_audio(&state, 7));
        assert!(finish_clean_eof(&mut state, 7, true));
        assert_eq!(state.position, 24.);
        assert_eq!(state.duration, 24.);
        assert_eq!(state.pending_seek_generation, None);
        assert_eq!(state.seek_first_audio_ms, None);
    }

    #[test]
    fn clean_seek_eof_does_not_override_pause_cancellation_or_other_generations() {
        for status in ["paused", "idle", "failed", "ended"] {
            let mut state = State::default();
            state.generation = 7;
            state.status = status.into();
            state.pending_seek_generation = Some(7);
            state.position = 30.;
            state.duration = 24.;
            assert!(!finish_clean_eof(&mut state, 7, true));
            assert_eq!(state.position, 30.);
        }
        let mut state = State::default();
        state.generation = 8;
        state.status = "buffering".into();
        state.pending_seek_generation = Some(8);
        assert!(!finish_clean_eof(&mut state, 7, true));
        state.pending_seek_generation = None;
        assert!(!finish_clean_eof(&mut state, 8, true));
    }

    #[test]
    fn invalid_position_values_are_rejected_before_use_by_play_seek_and_restore() {
        assert!(playback_position_value(Some(&json!(1e300)), 0.).is_err());
        assert_eq!(
            playback_position_value(Some(&json!(30.25)), 0.).unwrap(),
            30.25
        );
    }
    #[test]
    fn inspected_search_chapters_follow_the_resolved_video_position() {
        let url = "https://www.youtube.com/watch?v=6CVsBOjeDzk";
        let track = Track {
            provider: "youtube".into(),
            provider_id: "6CVsBOjeDzk".into(),
            source_url: url.into(),
            title: "Medley from ABBEY ROAD".into(),
            provenance: json!({"searchPlaybackChapters": {
                "videoId":"6CVsBOjeDzk",
                "chapters":[
                    {"id":"second","title":"Sun King","startTime":242,"endTime":389},
                    {"id":"first","title":"You Never Give Me Your Money","startTime":0,"endTime":242,
                     "suggestedTrack":{"title":"Unverified suggestion"}},
                    {"id":"bad","title":"Invalid","startTime":0,"endTime":500}
                ]
            }}),
            ..Track::default()
        };
        let mut candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:6CVsBOjeDzk".into(),
            url: url.into(),
            ..Candidate::default()
        };
        let mut different_video = candidate.clone();
        different_video.url = "https://www.youtube.com/watch?v=hwi2ynHPB80".into();
        attach_search_chapters(&track, &mut different_video, Some(389.));
        assert!(different_video.chapters.is_none());
        attach_search_chapters(&track, &mut candidate, Some(389.));
        let chapters = candidate.chapters.as_ref().unwrap();
        assert_eq!(chapters.len(), 2);
        assert!(chapters[0].suggested_track.is_none());
        let mut state = State {
            queue: vec![track],
            candidate: Some(candidate),
            position: 174.,
            ..State::default()
        };
        assert_eq!(state.chapter()["title"], "You Never Give Me Your Money");
        state.position = 242.;
        assert_eq!(state.chapter()["title"], "Sun King");
    }

    #[test]
    fn placeholder_source_chapters_do_not_replace_catalog_track_metadata() {
        let mut state = State::default();
        state.queue = vec![Track {
            title: "Gotta Be Cool".into(),
            artist: "Rafael, Luch".into(),
            ..Track::default()
        }];
        state.entries = vec!["catalog-track-occurrence".into()];
        state.position = 168.;
        state.candidate = Some(Candidate {chapters:Some(vec![serde_json::from_value(json!({"id":"chapter-0","title":"<Untitled Chapter 1>","startTime":0.,"endTime":418.,"confidence":"source_metadata_unverified"})).unwrap()]),..Candidate::default()});
        let snapshot = state.snapshot(true, true);
        assert_eq!(snapshot["track"]["title"], "Gotta Be Cool");
        assert_eq!(snapshot["track"]["artist"], "Rafael, Luch");
        assert!(snapshot["chapter"].is_null());
        state.candidate.as_mut().unwrap().chapters.as_mut().unwrap()[0].title =
            "Opening song".into();
        assert_eq!(
            state.snapshot(true, true)["chapter"]["title"],
            "Opening song"
        );
        assert_eq!(
            state.snapshot(true, true)["track"]["title"],
            "Gotta Be Cool"
        );
    }
    #[test]
    fn recovery_journal_keeps_the_denial_before_timeout_and_resets_for_new_intent() {
        let mut state = State::default();
        state.operation_id = Some("first".into());
        record_recovery_cause(
            &mut state,
            "Native HTTP byte range: HTTP 403 on media response",
        );
        record_recovery_facts(&mut state, RecoveryTrigger::OutputFailed);
        record_recovery_cause(&mut state, "Audio source extraction timed out");
        let causes = state.last_recovery.as_ref().unwrap()["causes"]
            .as_array()
            .unwrap();
        assert_eq!(causes.len(), 2);
        assert_eq!(causes[0]["httpStatus"], 403);
        assert_eq!(causes[1]["category"], "timeout");
        state.operation_id = Some("second".into());
        record_recovery_cause(&mut state, "Cancelled");
        assert_eq!(
            state.last_recovery.as_ref().unwrap()["causes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        for _ in 0..10 {
            record_recovery_cause(&mut state, "Audio source extraction timed out");
        }
        assert_eq!(
            state.last_recovery.as_ref().unwrap()["causes"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
    }
    include!("playback_paused_startup_resume_tests.rs");
    use super::*;

    #[test]
    fn view_memory_admission_covers_20k_100k_and_rejects_gigabyte_shells() {
        let track_bytes = std::mem::size_of::<Track>();
        let record_bytes = std::mem::size_of::<QueueRecordTrack>();
        assert!(
            record_bytes < track_bytes / 4,
            "Undo must use compact identity slots"
        );
        for count in [20_000, 100_000] {
            let live = view_live_bytes(std::iter::repeat_n(24, count), 0).unwrap();
            let retained = count * (24 + 320);
            eprintln!("view_budget count={count} track_inline={track_bytes} record_inline={record_bytes} live_estimate={live} retained_estimate={retained}");
            assert!(live < MAX_VIEW_LIVE_BYTES);
            assert!(retained < MAX_VIEW_RECORD_BYTES);
        }
        assert!(
            view_live_bytes(std::iter::repeat_n(24, 1_000_000), 0).unwrap() > MAX_VIEW_LIVE_BYTES
        );
        assert!(view_live_bytes(std::iter::once(usize::MAX), 0).is_none());
        assert!(view_live_bytes(std::iter::once(24), usize::MAX).is_none());
    }

    #[test]
    fn view_undo_retains_identity_and_lease_without_copying_track_shells() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("compact-undo.sqlite")).unwrap();
        let (mut state, manifest) = manifest_fixture(&store, 20_000, 1);
        let lease = Arc::downgrade(&state.view_leases[&manifest]);
        let undo = capture_queue_record(&state, 19_998);
        assert!(undo
            .queue
            .iter()
            .all(|track| matches!(track, QueueRecordTrack::View(_))));
        replace_queued_tracks(&mut state, vec![Track::default()], false);
        mark_queue_changed(&mut state);
        assert!(state.view_leases.is_empty());
        assert!(
            lease.upgrade().is_some(),
            "Undo pins the manifest after active replacement"
        );
        apply_queue_record(&mut state, undo);
        assert_eq!(state.queue.len(), 20_000);
        assert!(state.hydrated_view_entries.is_empty());
        let index = state.index;
        hydrate_view_positions(&mut state, &store, &[index]).unwrap();
        assert_eq!(state.track().unwrap().title, "Alpha");
        assert_eq!(state.hydrated_view_entries.len(), 1);
    }

    #[test]
    fn view_snapshot_restores_paused_track_and_settles_natural_end() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("view-snapshot.sqlite")).unwrap();
        for (
            index,
            position,
            expected_index,
            expected_position,
            expected_status,
            duration,
            title,
        ) in [
            (0, 30., 0, 30., "paused", 120., "Zulu"),
            (0, 119.8, 1, 0., "paused", 90., "Alpha"),
            (1, 89.8, 1, 0., "ended", 90., "Alpha"),
        ] {
            let (mut state, _) = manifest_fixture(&store, 2, index);
            let entries = state.entries.clone();
            state.status = "paused".into();
            state.position = position;
            let info = take_queue_snapshot(&mut state).unwrap();
            let id = info["snapshotId"].as_str().unwrap();
            replace_play_queue(&mut state, vec![queued("replacement")], 0);
            let (_, paused) = restore_queue_snapshot_state(&mut state, &store, id, None).unwrap();
            assert!(restore_needs_no_resolution(&mut state, paused));

            let snapshot = state.snapshot(true, false);
            assert_eq!(snapshot["status"], expected_status);
            assert_eq!(snapshot["track"]["title"], title);
            assert_eq!(snapshot["track"]["provider"], "youtube");
            assert_eq!(snapshot["duration"], duration);
            assert_eq!(snapshot["position"], expected_position);
            assert_eq!(snapshot["entryId"], entries[expected_index]);
            assert_eq!(state.natural_queue_end, expected_status == "ended");
        }
    }

    #[test]
    fn manual_fade_reads_cold_view_provider_and_playback_range() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("view-fade.sqlite")).unwrap();
        let tracks = [
            Track {
                id: "youtube:recording".into(),
                provider: "youtube".into(),
                provider_id: "recording".into(),
                ..Default::default()
            },
            Track {
                id: "radio:station".into(),
                provider: "radio".into(),
                provider_id: "station".into(),
                ..Default::default()
            },
            Track {
                id: "youtube:chapter".into(),
                provider: "youtube".into(),
                provider_id: "chapter".into(),
                playback_range: Some(burrata_core::models::PlaybackRange {
                    parent_track_id: "youtube:recording".into(),
                    chapter_id: "chapter".into(),
                    source_url: "https://youtu.be/recording".into(),
                    start_time: 30.,
                    end_time: 60.,
                    parent_title: "Recording".into(),
                    parent_duration_seconds: Some(120.),
                }),
                ..Default::default()
            },
        ];
        store.save_library_tracks(&tracks).unwrap();
        let rows: Vec<_> = tracks
            .iter()
            .map(|track| burrata_store::storage::TrackPrefixEntry {
                listing_id: track.id.clone(),
                playlist_position: None,
            })
            .collect();
        let manifest = store.create_playback_view_manifest(&rows).unwrap();
        let mut state = State::default();
        state.queue = tracks
            .into_iter()
            .map(|track| view_track_identity(track.id))
            .collect();
        state.entries = (0..state.queue.len())
            .map(|index| index.to_string())
            .collect();
        for entry in &state.entries {
            state.view_manifests.insert(entry.clone(), manifest.clone());
        }

        assert!(manual_fade_target_can_fade(&state, &store, None, 0));
        assert!(!manual_fade_target_can_fade(&state, &store, None, 1));
        assert!(!manual_fade_target_can_fade(&state, &store, None, 2));
        assert!(state.hydrated_view_entries.is_empty());
    }

    #[test]
    fn manual_fade_activation_keeps_playlist_source_on_replacement_entry() {
        let mut state = State::default();
        let source = QueueSource {
            playlist_id: "playlist".into(),
            occurrence_id: "playlist-occurrence".into(),
        };
        PlaybackSelection {
            manifest_id: None,
            manifest_lease: None,
            manifest_shuffle: false,
            tracks: vec![queued("selection")],
            candidate: None,
            album_context: None,
            context_name: None,
            sources: vec![Some(source.clone())],
        }
        .activate(&mut state, 0, Some("fade-entry".into()), false);

        assert_eq!(state.entries[0], "fade-entry");
        assert_eq!(state.queue_sources.len(), 1);
        assert_eq!(state.queue_sources["fade-entry"], source);
    }

    #[test]
    fn view_page_cache_reuses_polling_metadata_and_invalidates_on_catalog_edit() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::open_test_store(&directory.path().join("view-page-cache.sqlite")).unwrap();
        let (state, _) = manifest_fixture(&store, 405, 0);
        let mut page = state.snapshot_page(true, 200, 50);
        hydrate_view_snapshot(&state, &store, &mut page);
        let before = state
            .view_page_cache
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .library_revision;
        let mut repeated = state.snapshot_page(true, 200, 50);
        hydrate_view_snapshot(&state, &store, &mut repeated);
        assert_eq!(page["queue"], repeated["queue"]);
        assert_eq!(
            before,
            state
                .view_page_cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .library_revision
        );
        let changed = Track {
            id: "youtube:view-b".into(),
            provider: "youtube".into(),
            provider_id: "view-b".into(),
            title: "Changed".into(),
            ..Default::default()
        };
        store.save_library_tracks(&[changed]).unwrap();
        let mut refreshed = state.snapshot_page(true, 200, 50);
        hydrate_view_snapshot(&state, &store, &mut refreshed);
        assert_ne!(
            before,
            state
                .view_page_cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .library_revision
        );
        assert_eq!(refreshed["queue"][1]["title"], "Changed");
    }

    fn manifest_fixture(store: &Store, count: usize, index: usize) -> (State, String) {
        let tracks = vec![
            Track {
                id: "youtube:view-a".into(),
                provider: "youtube".into(),
                provider_id: "view-a".into(),
                title: "Zulu".into(),
                duration_seconds: Some(120.),
                ..Default::default()
            },
            Track {
                id: "youtube:view-b".into(),
                provider: "youtube".into(),
                provider_id: "view-b".into(),
                title: "Alpha".into(),
                duration_seconds: Some(90.),
                ..Default::default()
            },
        ];
        store.save_library_tracks(&tracks).unwrap();
        let prefix: Vec<_> = (0..count)
            .map(|position| burrata_store::storage::TrackPrefixEntry {
                listing_id: tracks[position % tracks.len()].id.clone(),
                playlist_position: None,
            })
            .collect();
        let manifest = store.create_playback_view_manifest(&prefix).unwrap();
        let mut logical: Vec<_> = prefix
            .iter()
            .map(|row| view_track_identity(row.listing_id.clone()))
            .collect();
        logical[index] = store
            .playback_view_tracks(&manifest, &[logical[index].id.clone()])
            .unwrap()
            .remove(0);
        let mut state = State::default();
        PlaybackSelection {
            manifest_id: Some(manifest.clone()),
            manifest_lease: Some(store.lease_playback_view_manifest(&manifest).unwrap()),
            manifest_shuffle: false,
            tracks: logical,
            candidate: None,
            album_context: None,
            context_name: Some("Library".into()),
            sources: Vec::new(),
        }
        .activate(&mut state, index, None, false);
        (state, manifest)
    }

    #[test]
    fn large_view_queue_preserves_global_navigation_occurrences_and_public_cap() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("large-view.sqlite")).unwrap();
        let (mut state, _) = manifest_fixture(&store, 10_005, 10_001);
        assert_eq!(state.queue.len(), 10_005);
        assert_eq!(state.index, 10_001);
        assert_eq!(state.entries.iter().collect::<HashSet<_>>().len(), 10_005);
        assert!(PlaybackService::validate_queue_structure(&state.queue).is_err());
        assert_eq!(
            queue_next(state.queue.len(), 10_001, "off", 1, false),
            Some(10_002)
        );
        assert_eq!(
            queue_next(state.queue.len(), 10_004, "all", 1, true),
            Some(0)
        );
        assert_eq!(
            queue_next(state.queue.len(), 10_004, "one", 1, true),
            Some(10_004)
        );
        assert_eq!(queue_next(state.queue.len(), 10_004, "off", 1, true), None);
        let original_entries = state.entries.clone();
        set_queue_shuffle(&mut state, true);
        set_queue_shuffle(&mut state, false);
        assert_eq!(state.entries, original_entries);
        for index in [0, 10_002, 10_004, 10_001] {
            state.index = index;
            hydrate_view_positions(&mut state, &store, &[index]).unwrap();
            assert_eq!(
                state.track().unwrap().id,
                if index % 2 == 0 {
                    "youtube:view-a"
                } else {
                    "youtube:view-b"
                }
            );
            assert!(!state.track().unwrap().title.is_empty());
            assert_eq!(state.hydrated_view_entries.len(), 1);
            assert_eq!(
                state
                    .queue
                    .iter()
                    .filter(|track| !track.title.is_empty())
                    .count(),
                1
            );
        }
        let mut page = state.snapshot_page(true, 10_000, 50);
        hydrate_view_snapshot(&state, &store, &mut page);
        assert_eq!(page["queueTotal"], 10_005);
        assert_eq!(page["queueOffset"], 10_000);
        assert_eq!(page["queueHasMore"], false);
        assert_eq!(page["queue"].as_array().unwrap().len(), 5);
        assert_eq!(page["queueEntryIds"][0], original_entries[10_000]);
        assert_eq!(page["queue"][0]["title"], "Zulu");
        assert_eq!(
            state.snapshot(true, true)["queue"]
                .as_array()
                .unwrap()
                .len(),
            50
        );
    }

    #[test]
    fn large_view_checkpoint_and_undo_keep_manifest_and_duplicate_ownership() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("view-restore.sqlite")).unwrap();
        let (mut state, manifest) = manifest_fixture(&store, 10_005, 1);
        state.status = "paused".into();
        let entries = state.entries.clone();
        let undo = capture_queue_record(&state, 10_003);
        replace_play_queue(
            &mut state,
            vec![Track {
                id: "other".into(),
                ..Default::default()
            }],
            0,
        );
        assert!(state.view_manifests.is_empty());
        apply_queue_record(&mut state, undo);
        assert_eq!(state.entries, entries);
        assert_eq!(state.view_manifests.len(), 10_005);
        let (queue, mut session) = state.backup_checkpoint_values();
        assert!(
            queue["tracks"][100].get("title").is_none(),
            "persist identity references, not library metadata"
        );
        assert_eq!(queue["queueManifestRefs"][&entries[100]], manifest);
        merge_persisted_queue(&mut session, &queue).unwrap();
        let mut restored = State::default();
        restore_view_state(&mut restored, &session, &store).unwrap();
        assert_eq!(restored.entries, entries);
        assert_eq!(restored.index, state.index);
        assert_eq!(restored.track().unwrap().title, "Alpha");
        let mut outside = session.clone();
        outside["tracks"][state.index]["id"] = json!("outside-this-manifest");
        assert!(restore_view_state(&mut State::default(), &outside, &store).is_err());
    }

    #[test]
    fn view_queue_metadata_sort_uses_bounded_hydration_without_materializing_queue() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("view-sort.sqlite")).unwrap();
        let (mut state, _) = manifest_fixture(&store, 405, 0);
        let original = state.entries.clone();
        let collator = burrata_store::track_sort_text::collator().unwrap();
        let (scope, keys) = ViewSortKeys::capture(&state, "title").unwrap();
        let destinations = keys.sort(&store, "title", false, collator).unwrap();
        scope.apply(&mut state, destinations).unwrap();
        assert_eq!(state.entries[0], original[0]);
        let expected: Vec<_> = (1..405)
            .filter(|index| index % 2 == 1)
            .chain((1..405).filter(|index| index % 2 == 0))
            .map(|index| original[index].clone())
            .collect();
        assert_eq!(state.entries[1..], expected);
        assert_eq!(
            state
                .queue
                .iter()
                .filter(|track| !track.title.is_empty())
                .count(),
            1
        );
    }

    #[test]
    fn view_queue_sort_rejects_changed_queue_or_current_occurrence() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::open_test_store(&directory.path().join("view-sort-stale.sqlite")).unwrap();
        let (mut state, _) = manifest_fixture(&store, 5, 0);
        let collator = burrata_store::track_sort_text::collator().unwrap();
        for change_queue in [true, false] {
            let (scope, keys) = ViewSortKeys::capture(&state, "title").unwrap();
            let destinations = keys.sort(&store, "title", false, collator).unwrap();
            let expected_error = if change_queue {
                mark_queue_changed(&mut state);
                "Queue revision changed before sort"
            } else {
                state.index += 1;
                "Current queue item changed before sort"
            };
            let revision = state.queue_revision;
            let entries = state.entries.clone();
            assert_eq!(
                scope.apply(&mut state, destinations).unwrap_err(),
                expected_error
            );
            assert_eq!(state.queue_revision, revision);
            assert_eq!(state.entries, entries);
        }
    }

    #[test]
    fn queue_structure_keeps_unplayable_future_occurrences_until_activation() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::open_test_store(&directory.path().join("queue-activation.sqlite")).unwrap();
        let healthy = Track {
            id: "catalog:healthy".into(),
            provider: "catalog".into(),
            provider_id: "healthy".into(),
            title: "Healthy recording".into(),
            ..Default::default()
        };
        let blank_title = Track {
            id: "catalog:blank-title".into(),
            provider: "catalog".into(),
            provider_id: "blank-title".into(),
            title: "  ".into(),
            ..Default::default()
        };
        let future_path = directory.path().join("unregistered.wav");
        std::fs::write(&future_path, b"not opened by queue validation").unwrap();
        let stale_local = Track {
            id: "local:unregistered".into(),
            provider: "local".into(),
            provider_id: "unregistered".into(),
            title: "Unregistered future track".into(),
            local_path: Some(future_path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let tracks = vec![healthy.clone(), blank_title.clone(), stale_local.clone()];

        PlaybackService::validate_queue_structure(&tracks).unwrap();

        let mut state = State::default();
        state.queue = tracks;
        state.entries = vec![
            "healthy-occurrence".into(),
            "blank-occurrence".into(),
            "local-occurrence".into(),
        ];
        let entries_before_activation = state.entries.clone();
        let queue_before_activation = state.queue.clone();
        assert_eq!(state.track().unwrap().id, healthy.id);
        assert!(validate_activation_track(&store, state.track().unwrap(), None).is_ok());

        state.index = 1;
        let title_error =
            validate_activation_track(&store, state.track().unwrap(), None).unwrap_err();
        assert_eq!(title_error, "Track identity or title is missing");
        assert!(should_skip_exhausted_failure(&title_error));

        state.index = 2;
        let local_error =
            validate_activation_track(&store, state.track().unwrap(), None).unwrap_err();
        assert_eq!(local_error, "Local audio is not registered in the library");
        assert!(should_skip_exhausted_failure(&local_error));
        assert!(future_path.is_file());

        let audition = burrata_providers::playback_sources::selected_preview_track(
            &stale_local,
            &Candidate {
                id: "youtube:abcdefghijk".into(),
                provider: "youtube".into(),
                url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
                ..Default::default()
            },
        );
        assert!(audition.local_path.is_none());
        assert!(validate_activation_track(&store, &audition, None).is_ok());

        assert_eq!(
            state.entries.iter().map(String::as_str).collect::<Vec<_>>(),
            ["healthy-occurrence", "blank-occurrence", "local-occurrence"]
        );
        assert_eq!(state.entries, entries_before_activation);
        assert_eq!(state.queue, queue_before_activation);

        assert!(PlaybackService::validate_queue_structure(&[]).is_err());
        assert!(PlaybackService::validate_queue_structure(&vec![healthy; 10_001]).is_err());
    }

    #[test]
    fn preloaded_local_source_requires_its_exact_asset_registration_at_handoff() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("preloaded-asset.sqlite");
        let path = directory.path().join("registered.wav");
        std::fs::write(&path, b"registered asset bytes").unwrap();
        let store = crate::open_test_store(&database).unwrap();
        let track = Track {
            id: "catalog:asset-track".into(),
            provider: "catalog".into(),
            provider_id: "asset-track".into(),
            title: "Registered recording".into(),
            ..Default::default()
        };
        let asset = burrata_core::models::LocalAsset {
            id: "asset-preloaded".into(),
            recording_id: track.id.clone(),
            path: path.to_string_lossy().into_owned(),
            hash: "registered-hash".into(),
            source_codec: "wav".into(),
            final_codec: "wav".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(30.0),
            size_bytes: Some(22),
            bitrate_origin: None,
            processing: "original".into(),
            track: track.clone(),
        };
        store.save_asset(&asset).unwrap();
        let resolved = burrata_providers::playback_sources::ResolvedSource {
            origin: burrata_providers::playback_sources::ResolvedSourceOrigin::Existing,
            source: crate::native_output::AudioSource {
                input: asset.path.clone(),
                ffmpeg: "ffmpeg".into(),
                headers: Vec::new(),
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            candidate: None,
            quality: json!({
                "sourceKind":"localAsset",
                "assetId":asset.id.clone(),
                "hash":asset.hash.clone(),
            }),
            station: None,
            duration: Some(30.0),
        };
        // A cleared Track assetId/path cannot stand in for the resolved asset's
        // proof, but the exact registered asset still permits the handoff.
        let cleared_track = track.clone();
        let proof = resolved_activation_proof(Some(&resolved)).unwrap();
        assert!(validate_activation_track(&store, &cleared_track, proof.as_ref()).is_ok());

        rusqlite::Connection::open(&database)
            .unwrap()
            .execute("DELETE FROM local_assets WHERE id=?1", [&asset.id])
            .unwrap();
        let error = validate_activation_track(&store, &cleared_track, proof.as_ref()).unwrap_err();
        assert_eq!(error, "Local audio is not registered in the library");
        assert!(path.is_file());
        assert!(should_skip_exhausted_failure(&error));
    }

    #[test]
    fn active_local_asset_identity_precedes_remote_candidate_for_detection() {
        let candidate = Candidate {
            id: "remote-candidate".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        let local =
            native_detection_source_identity(Some("asset:active"), Some(&candidate)).unwrap();
        assert_eq!(local.provider_source_id(), ("local", "asset:active"));

        let remote = native_detection_source_identity(None, Some(&candidate)).unwrap();
        assert_eq!(remote.provider_source_id(), ("youtube", "remote-candidate"));
        let catalog_track = Track {
            id: "musicbrainz:recording-a".into(),
            provider: "musicbrainz".into(),
            provider_id: "recording-a".into(),
            asset_id: Some("unselected-downloaded-copy".into()),
            ..Track::default()
        };
        assert!(
            !burrata_providers::playing_track_detections::requires_verified_local_hash(
                &catalog_track,
                Some(&remote),
                false,
            )
        );
        assert!(
            burrata_providers::playing_track_detections::requires_verified_local_hash(
                &catalog_track,
                Some(&local),
                true,
            )
        );
    }

    #[test]
    fn detection_owner_rejects_a_different_active_candidate_even_when_track_is_same() {
        let candidate = Candidate {
            id: "video-A".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        assert!(same_detection_candidate_identity(
            Some(&candidate),
            Some(("youtube", "video-A"))
        ));
        assert!(!same_detection_candidate_identity(
            Some(&candidate),
            Some(("youtube", "video-B"))
        ));
        assert!(!same_detection_candidate_identity(Some(&candidate), None));
        assert!(same_detection_candidate_identity(None, None));
    }

    fn opus_decode_policy_fixture() -> (
        crate::native_output::AudioSource,
        burrata_core::models::LocalAsset,
    ) {
        let track = Track {
            id: "track-opus".into(),
            ..Track::default()
        };
        let asset = burrata_core::models::LocalAsset {
            id: "asset-opus".into(),
            recording_id: track.id.clone(),
            path: "/music/test.opus".into(),
            hash: "content-hash".into(),
            source_codec: "opus".into(),
            final_codec: "opus".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: Some(48_000),
            channels: Some(2),
            bit_depth: None,
            duration_seconds: Some(20.0),
            size_bytes: Some(1024),
            bitrate_origin: None,
            processing: "original".into(),
            track,
        };
        let source = crate::native_output::AudioSource {
            input: asset.path.clone(),
            ffmpeg: "ffmpeg".into(),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        };
        (source, asset)
    }

    #[test]
    fn invalid_opus_tags_fall_back_only_to_independent_verified_analysis() {
        let tags = crate::loudness_analysis::LocalTagMeasurements {
            album: None,
            album_artist: None,
            track_replaygain: None,
            album_replaygain: None,
            replaygain_comment_present: true,
            opus_r128_track_gain_db: None,
            opus_r128_album_gain_db: None,
            opus_r128_track_tag_present: true,
            opus_r128_album_tag_present: false,
            opus_output_gain_tag_db: None,
            file_seal: None,
        };
        let resource = crate::loudness::LoudnessResourceIdentity::track(
            "asset-opus",
            "a".repeat(64),
            crate::loudness::AudioRange::WHOLE_FILE,
        );
        let mut record = crate::loudness::LoudnessRecord {
            schema_version: crate::loudness::LOUDNESS_SCHEMA_VERSION,
            resource,
            analyzer_version: "fixture".into(),
            provenance: crate::loudness::MeasurementProvenance::FfmpegAnalysis,
            integrated_lufs: Some(-24.0),
            true_peak_dbtp: Some(-3.0),
            sample_rate: Some(48_000),
            channels: 2,
            measured_at: "2026-10-27T00:00:00Z".into(),
            stereo_mix_true_peak_dbtp: Some(-3.0),
            stereo_mix_integrated_lufs: Some(-24.0),
            stereo_mix_matrix: Some("web-audio-stereo-identity-v1".into()),
            stereo_mix_layout: Some("stereo".into()),
            maximum_member_safe_true_peak_dbtp: None,
            maximum_member_native_safe_true_peak_dbtp: None,
            conservative_channel_sum_bound: false,
            local_file_seals: vec![],
            opus_decoder_proofs: vec![],
        };
        assert!(record.validate().is_ok());
        let selected = local_track_normalization_decision(
            Some(&tags),
            true,
            crate::loudness::AudioRange::WHOLE_FILE,
            Some(-3.0),
            true,
            Some(&record),
            crate::loudness::GainPolicy::default(),
            crate::loudness::NormalizationMode::Track,
            true,
        );
        assert_eq!(
            selected,
            Some((2.0, crate::loudness::MeasurementProvenance::FfmpegAnalysis))
        );
        assert_eq!(
            local_track_normalization_decision(
                Some(&tags),
                true,
                crate::loudness::AudioRange::WHOLE_FILE,
                Some(-3.0),
                true,
                None,
                crate::loudness::GainPolicy::default(),
                crate::loudness::NormalizationMode::Track,
                true,
            ),
            None,
        );
        record.integrated_lufs = None;
        record.stereo_mix_integrated_lufs = None;
        assert_eq!(
            local_track_normalization_decision(
                Some(&tags),
                true,
                crate::loudness::AudioRange::WHOLE_FILE,
                Some(-3.0),
                true,
                Some(&record),
                crate::loudness::GainPolicy::default(),
                crate::loudness::NormalizationMode::Track,
                true,
            ),
            None,
        );
    }

    #[test]
    fn gapless_diagnostic_keeps_old_owner_and_rejects_stale_or_overlapping_handoffs() {
        let mut state = State::default();
        state.generation = 7;
        state.status = "playing".into();
        let mut track = Track::default();
        track.id = "old-recording".into();
        track.duration_seconds = Some(4.0);
        state.queue = vec![track, Track::default()];
        state.entries = vec!["old-entry".into(), "next-entry".into()];
        state.index = 0;
        state.position = 10.0;
        state.duration = 4.0;
        state.preload = Some(Preloaded {
            handoff: PreloadHandoff::default(),
            buffered_audio: None,
            preparation_trace: None,
            generation: 8,
            index: 1,
            entry: "next-entry".into(),
            candidate: None,
            quality: json!({}),
            duration: Some(24.0),
            steady_http_stream: false,
            offset: 0.0,
            end: None,
            loudness_status: crate::loudness_manager::LoudnessStatus::off(),
            loudness_album_context: None,
            opus_decoder_capability: None,
            crossfade_seconds: None,
        });
        let (snapshot, moment) = gapless_completion_diagnostic(&state, 7, 8, 12.0).unwrap();
        assert!(matches!(
            moment,
            burrata_providers::playback_diagnostics::NativeDiagnosticMoment::CleanEof
        ));
        assert_eq!(snapshot["generation"], 7);
        assert_eq!(snapshot["entryId"], "old-entry");
        assert_eq!(snapshot["position"], 12.0);
        assert_eq!(snapshot["duration"], 12.0);
        assert_eq!(snapshot["track"]["durationSeconds"], 4.0);
        assert_eq!(state.position, 10.0, "diagnostics never mutate playback");
        assert_eq!(state.duration, 4.0);
        assert!(gapless_completion_diagnostic(&state, 6, 8, 12.0).is_none());
        assert!(gapless_completion_diagnostic(&state, 7, 9, 12.0).is_none());
        assert!(gapless_completion_diagnostic(&state, 7, 8, f64::NAN).is_none());
        state.entries[1] = "replaced-entry".into();
        assert!(gapless_completion_diagnostic(&state, 7, 8, 12.0).is_none());
        state.entries[1] = "next-entry".into();
        state.offset = 6.0;
        assert!(matches!(
            gapless_completion_diagnostic(&state, 7, 8, 12.0).unwrap().1,
            burrata_providers::playback_diagnostics::NativeDiagnosticMoment::OutputEnded
        ));
        state.offset = 0.0;
        state.end = Some(12.0);
        assert!(matches!(
            gapless_completion_diagnostic(&state, 7, 8, 12.0).unwrap().1,
            burrata_providers::playback_diagnostics::NativeDiagnosticMoment::OutputEnded
        ));
        state.end = None;
        state.crossfade_transition = Some(NativeCrossfadeTransition {
            from_generation: 7,
            to_generation: 8,
            from_entry: "old-entry".into(),
            to_entry: "next-entry".into(),
            progress: 0.5,
        });
        assert!(gapless_completion_diagnostic(&state, 7, 8, 12.0).is_none());
        // Once the incoming occurrence is adopted, even a delayed old decoder
        // completion cannot project clean EOF onto the new owner.
        state.generation = 8;
        state.index = 1;
        state.crossfade_transition = None;
        state.preload = None;
        assert!(gapless_completion_diagnostic(&state, 7, 8, 12.0).is_none());
        assert!(gapless_completion_diagnostic(&state, 8, 9, 12.0).is_none());
    }

    #[test]
    fn refresh_and_preload_adoption_preserve_the_exact_qualified_opus_decoder() {
        let capability = ActiveOpusDecoderCapability {
            executable_path: if cfg!(windows) {
                std::path::PathBuf::from(r"C:\qualified\ffmpeg.exe")
            } else {
                std::path::PathBuf::from("/qualified/ffmpeg")
            },
            executable_sha256: "a".repeat(64),
        };
        assert!(capability.executable_path.is_absolute());
        let refreshed =
            registered_source_with_opus_capability("/music/track.ogg", Some(&capability));
        assert_eq!(refreshed.ffmpeg, capability.executable_path);
        assert_eq!(
            active_opus_decoder_capability(&refreshed),
            Some(capability.clone()),
        );
        let mut state = State::default();
        state.opus_decoder_capability = Some(capability.clone());
        let active_refresh = registered_source_with_opus_capability(
            "/music/track.ogg",
            state.opus_decoder_capability.as_ref(),
        );
        assert_eq!(
            active_opus_decoder_capability(&active_refresh),
            Some(capability.clone())
        );

        let preload = Preloaded {
            handoff: PreloadHandoff::default(),
            buffered_audio: None,
            preparation_trace: None,
            generation: 8,
            index: 0,
            entry: "entry".into(),
            candidate: None,
            quality: json!({}),
            duration: Some(20.0),
            steady_http_stream: false,
            offset: 0.0,
            end: None,
            loudness_status: crate::loudness_manager::LoudnessStatus::off(),
            loudness_album_context: None,
            opus_decoder_capability: Some(capability.clone()),
            crossfade_seconds: None,
        };
        state.opus_decoder_capability = None;
        adopt_preloaded_opus_capability(&mut state, &preload);
        let adopted = registered_source_with_opus_capability(
            "/music/track.ogg",
            state.opus_decoder_capability.as_ref(),
        );
        assert_eq!(adopted.ffmpeg, capability.executable_path);
        assert_eq!(active_opus_decoder_capability(&adopted), Some(capability));
    }

    #[test]
    fn opus_decoder_proof_is_bound_to_current_asset_hash_and_decoder_bytes() {
        let proof = crate::loudness::OpusDecoderProof {
            asset_id: "asset-a".into(),
            file_hash: "a".repeat(64),
            decoder_sha256: "b".repeat(64),
            probe_schema_version: 1,
        };
        assert!(proof.validates_for("asset-a", &"a".repeat(64), &"b".repeat(64)));
        assert!(!proof.validates_for("asset-b", &"a".repeat(64), &"b".repeat(64)));
        assert!(!proof.validates_for("asset-a", &"c".repeat(64), &"b".repeat(64)));
        assert!(!proof.validates_for("asset-a", &"a".repeat(64), &"d".repeat(64)));
    }

    #[test]
    fn opus_r128_album_identity_requires_exact_album_and_artist_metadata() {
        let mut track = Track {
            album: Some("Night Drive".into()),
            album_artist: Some("The Example Band".into()),
            ..Track::default()
        };
        let tags = crate::loudness_analysis::LocalTagMeasurements {
            album: Some("night drive".into()),
            album_artist: Some("the example band".into()),
            track_replaygain: None,
            album_replaygain: None,
            replaygain_comment_present: false,
            opus_r128_track_gain_db: None,
            opus_r128_album_gain_db: Some(-2.0),
            opus_r128_track_tag_present: false,
            opus_r128_album_tag_present: true,
            opus_output_gain_tag_db: None,
            file_seal: None,
        };
        assert!(opus_r128_album_identity_matches(&tags, &track));
        track.album = Some("Night Drive (Deluxe)".into());
        assert!(!opus_r128_album_identity_matches(&tags, &track));
        track.album = Some("Night Drive".into());
        track.album_artist = Some("Different Artist".into());
        assert!(!opus_r128_album_identity_matches(&tags, &track));
        track.album_artist = Some("The Example Band".into());
        let mut missing_artist = tags.clone();
        missing_artist.album_artist = None;
        assert!(!opus_r128_album_identity_matches(&missing_artist, &track));
        let mut no_album = tags.clone();
        no_album.album = None;
        track.album = None;
        assert!(!opus_r128_album_identity_matches(&no_album, &track));
        track.album = Some("Night Drive".into());
        let mut no_artist = tags.clone();
        no_artist.album_artist = None;
        track.album_artist = None;
        assert!(!opus_r128_album_identity_matches(&no_artist, &track));
        let mut no_track_album = track.clone();
        no_track_album.album = None;
        let mut no_track_artist = track.clone();
        no_track_artist.album_artist = None;
        assert!(!opus_r128_album_identity_matches(&tags, &no_track_album));
        assert!(!opus_r128_album_identity_matches(&tags, &no_track_artist));
        let both_unidentified = crate::loudness_analysis::LocalTagMeasurements {
            album: None,
            album_artist: None,
            ..tags.clone()
        };
        let both_track_unidentified = Track::default();
        assert!(!opus_r128_album_identity_matches(
            &both_unidentified,
            &both_track_unidentified
        ));
        track.album_artist = Some("The Example Band".into());
        let exact_context = crate::loudness::LoudnessResourceIdentity::album(
            vec![crate::loudness::LoudnessAssetIdentity {
                asset_id: "opus-asset".into(),
                file_hash: "opus-hash".into(),
                range: crate::loudness::AudioRange::WHOLE_FILE,
            }],
            vec![],
        );
        assert!(opus_r128_album_context_matches(
            &tags,
            &track,
            Some(&exact_context),
            "opus-asset",
            "opus-hash",
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!opus_r128_album_context_matches(
            &tags,
            &track,
            Some(&exact_context),
            "different-asset",
            "opus-hash",
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!opus_r128_album_context_matches(
            &tags,
            &track,
            Some(&exact_context),
            "opus-asset",
            "other-hash",
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!opus_r128_album_context_matches(
            &tags,
            &track,
            None,
            "opus-asset",
            "opus-hash",
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!opus_r128_album_context_matches(
            &tags,
            &track,
            Some(&exact_context),
            "opus-asset",
            "opus-hash",
            crate::loudness::AudioRange {
                start_seconds: 8.0,
                end_seconds: None
            },
        ));
    }

    #[test]
    fn native_opus_decode_policy_requires_exact_registered_whole_local_resource() {
        let (source, asset) = opus_decode_policy_fixture();
        let probed = CurrentPlayableCodec {
            codec: "opus".into(),
            container: "ogg".into(),
        };
        assert!(native_opus_decode_policy_eligible(
            &source,
            &asset,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(native_opus_decode_preprobe_eligible(
            &source,
            &asset,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!native_opus_decode_preprobe_eligible(
            &source,
            &asset,
            crate::loudness::NormalizationMode::Off,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!native_opus_decode_preprobe_eligible(
            &source,
            &asset,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange {
                start_seconds: 2.0,
                end_seconds: None
            },
        ));
        let mut selected = source.clone();
        apply_native_opus_decode_policy(&mut selected, &asset, "a".repeat(64));
        assert_eq!(
            selected.decoder_hint.as_ref().unwrap().decode_policy,
            crate::native_output::AudioSourceDecodePolicy::FfmpegOggOpusHeadGain,
        );
        let mut transcoded = asset.clone();
        transcoded.source_codec = "opus".into();
        transcoded.final_codec = "mp3".into();
        assert!(!current_file_is_ogg_opus(&transcoded, &probed));
        assert!(!native_opus_decode_policy_eligible(
            &source,
            &transcoded,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        let mut mp3_playable = source.clone();
        mp3_playable.input = "/music/test.mp3".into();
        let mut mp3_asset = asset.clone();
        mp3_asset.path = mp3_playable.input.clone();
        mp3_asset.source_codec = "opus".into();
        mp3_asset.final_codec = "mp3".into();
        assert!(!native_opus_decode_policy_eligible(
            &mp3_playable,
            &mp3_asset,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!current_file_is_ogg_opus(
            &asset,
            &CurrentPlayableCodec {
                codec: "mp3".into(),
                container: "ogg".into()
            },
        ));
        assert!(!current_file_is_ogg_opus(
            &asset,
            &CurrentPlayableCodec {
                codec: "opus".into(),
                container: "matroska,webm".into()
            },
        ));
        assert!(!native_opus_decode_policy_eligible(
            &source,
            &asset,
            &probed,
            crate::loudness::NormalizationMode::Off,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        assert!(!native_opus_decode_policy_eligible(
            &source,
            &asset,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange {
                start_seconds: 2.0,
                end_seconds: None
            },
        ));
        let mut other_path = source.clone();
        other_path.input = "/music/other.opus".into();
        assert!(!native_opus_decode_policy_eligible(
            &other_path,
            &asset,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        let mut remote = source.clone();
        remote.input = "https://media.example/test.opus".into();
        assert!(!native_opus_decode_policy_eligible(
            &remote,
            &asset,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        let mut cenc = source.clone();
        cenc.cenc = Some(crate::native_output::EncryptedMp4Audio::new(
            crate::native_output::CencDecryptionKey::from_hex("00112233445566778899aabbccddeeff")
                .unwrap(),
        ));
        assert!(!native_opus_decode_policy_eligible(
            &cenc,
            &asset,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
        let mut non_opus = asset.clone();
        non_opus.source_codec = "flac".into();
        non_opus.final_codec = "flac".into();
        assert!(!native_opus_decode_policy_eligible(
            &source,
            &non_opus,
            &probed,
            crate::loudness::NormalizationMode::Track,
            crate::loudness::AudioRange::WHOLE_FILE,
        ));
    }

    #[test]
    fn a_stream_measurement_finishing_mid_song_never_changes_the_applied_gain() {
        use crate::stream_loudness::{StreamLoudnessInfo, StreamLoudnessState};
        let mut state = State::default();
        state.generation = 9;
        state.loudness_status = crate::loudness_manager::LoudnessStatus {
            mode: crate::loudness::NormalizationMode::Track,
            status: crate::loudness_manager::LoudnessStatusKind::Applied,
            applied_gain_db: -4.0,
            measurement_source: Some(crate::loudness::MeasurementProvenance::StreamProviderHint),
            reason: None,
            source_resource_key: Some("stream:youtube:abc".into()),
            stream: Some(StreamLoudnessInfo {
                state: StreamLoudnessState::Estimated,
                lufs: Some(-14.0),
                true_peak_dbtp: None,
                estimate_origin: Some("YouTube".into()),
            }),
            album: None,
        };
        let before = state.loudness_status.clone();
        let measured = StreamLoudnessInfo {
            state: StreamLoudnessState::Measured,
            lufs: Some(-9.8),
            true_peak_dbtp: Some(-0.4),
            estimate_origin: None,
        };
        // A stale generation changes nothing at all.
        assert!(!apply_stream_measurement(&mut state, 8, measured.clone()));
        assert_eq!(state.loudness_status, before);
        // The current generation shows the measurement but keeps its gain,
        // status, mode and source exactly as the track start chose them.
        assert!(apply_stream_measurement(&mut state, 9, measured.clone()));
        let mut expected = before;
        expected.stream = Some(measured);
        assert_eq!(state.loudness_status, expected);
        assert_eq!(state.loudness_status.applied_gain_db, -4.0);
    }

    #[test]
    fn native_normalization_route_status_is_generation_bound() {
        let unavailable = |reason: &str| {
            crate::loudness_manager::LoudnessStatus::unavailable(
                crate::loudness::NormalizationMode::Track,
                reason,
                Some("verified-resource".into()),
            )
        };
        let mut state = State::default();
        state.generation = 4;
        assert!(!apply_normalization_selection(
            &mut state,
            3,
            unavailable("stale")
        ));
        assert_eq!(
            state.loudness_status,
            crate::loudness_manager::LoudnessStatus::off()
        );
        assert!(apply_normalization_selection(
            &mut state,
            4,
            unavailable("current")
        ));
        assert_eq!(state.loudness_status.reason.as_deref(), Some("current"));

        state.entries.push("next-entry".into());
        state.preload = Some(Preloaded {
            handoff: PreloadHandoff::default(),
            buffered_audio: None,
            preparation_trace: None,
            generation: 9,
            index: 0,
            entry: "next-entry".into(),
            candidate: None,
            quality: json!({}),
            duration: Some(20.0),
            steady_http_stream: false,
            offset: 0.0,
            end: None,
            loudness_status: crate::loudness_manager::LoudnessStatus::off(),
            loudness_album_context: None,
            opus_decoder_capability: None,
            crossfade_seconds: None,
        });
        assert!(apply_normalization_selection(
            &mut state,
            9,
            unavailable("preload")
        ));
        assert_eq!(
            state
                .preload
                .as_ref()
                .unwrap()
                .loudness_status
                .reason
                .as_deref(),
            Some("preload")
        );
        assert!(!apply_normalization_selection(
            &mut state,
            10,
            unavailable("obsolete preload")
        ));
    }

    #[test]
    fn album_loudness_context_follows_queue_occurrence_ids_across_reorder_and_remove() {
        let first = Track {
            id: "same-recording".into(),
            asset_id: Some("asset-first".into()),
            ..Track::default()
        };
        let second = Track {
            id: "same-recording".into(),
            asset_id: Some("asset-second".into()),
            ..Track::default()
        };
        let resource = crate::loudness::LoudnessResourceIdentity::album(
            vec![
                crate::loudness::LoudnessAssetIdentity {
                    asset_id: "asset-first".into(),
                    file_hash: "hash-first".into(),
                    range: crate::loudness::AudioRange::WHOLE_FILE,
                },
                crate::loudness::LoudnessAssetIdentity {
                    asset_id: "asset-second".into(),
                    file_hash: "hash-second".into(),
                    range: crate::loudness::AudioRange::WHOLE_FILE,
                },
            ],
            vec![0.0],
        );
        let mut state = State::default();
        state.queue = vec![first.clone(), second.clone(), Track::default()];
        state.entries = vec!["same-1".into(), "same-2".into(), "other".into()];
        validate_loudness_album_queue_binding(&resource, &state.queue[..2]).unwrap();
        let measured_with_silence =
            crate::loudness::LoudnessResourceIdentity::album(resource.members.clone(), vec![1.0]);
        assert!(
            validate_loudness_album_queue_binding(&measured_with_silence, &state.queue[..2])
                .is_err()
        );
        bind_loudness_context_to_queue_range(&mut state, 0, 2, Some(&resource));

        reorder_queue_state(&mut state, 0, 1, None).unwrap();
        assert_eq!(
            state.entries,
            vec!["same-2".to_owned(), "same-1".to_owned(), "other".to_owned()]
        );
        assert_eq!(state.loudness_queue_contexts.get("same-1"), Some(&resource));
        assert_eq!(state.loudness_queue_contexts.get("same-2"), Some(&resource));

        remove_queue_occurrences(&mut state, &[0], None).unwrap();
        assert!(!state.loudness_queue_contexts.contains_key("same-2"));
        assert_eq!(state.loudness_queue_contexts.get("same-1"), Some(&resource));
    }

    #[test]
    fn webview_album_context_requires_unique_exact_zero_gap_resource_members() {
        use crate::loudness::{AudioRange, LoudnessAssetIdentity, LoudnessResourceIdentity};

        let members = vec![
            LoudnessAssetIdentity {
                asset_id: "asset-a".into(),
                file_hash: "a".repeat(64),
                range: AudioRange::WHOLE_FILE,
            },
            LoudnessAssetIdentity {
                asset_id: "asset-b".into(),
                file_hash: "b".repeat(64),
                range: AudioRange::WHOLE_FILE,
            },
        ];
        let exact = LoudnessResourceIdentity::album(members.clone(), vec![0.0]);
        assert!(validate_loudness_album_resource_member(
            &exact,
            "asset-a",
            &"a".repeat(64),
            AudioRange::WHOLE_FILE,
        )
        .is_ok());
        assert!(validate_loudness_album_resource_member(
            &exact,
            "asset-a",
            &"a".repeat(64),
            AudioRange {
                start_seconds: 10.0,
                end_seconds: Some(20.0),
            },
        )
        .is_err());

        let duplicate = LoudnessResourceIdentity::album(
            vec![members[0].clone(), members[0].clone()],
            vec![0.0],
        );
        assert!(validate_loudness_album_resource_member(
            &duplicate,
            "asset-a",
            &"a".repeat(64),
            AudioRange::WHOLE_FILE,
        )
        .is_err());

        let nonzero_gap = LoudnessResourceIdentity::album(members, vec![0.25]);
        assert!(validate_loudness_album_resource_member(
            &nonzero_gap,
            "asset-a",
            &"a".repeat(64),
            AudioRange::WHOLE_FILE,
        )
        .is_err());
    }

    #[test]
    fn replacing_queue_rekeys_audition_only_for_retained_current_playback() {
        let current = Track {
            id: "downloaded-recording".into(),
            local_path: Some("/music/download.flac".into()),
            ..Track::default()
        };
        let next = Track {
            id: "next-recording".into(),
            ..Track::default()
        };
        let mut state = State::default();
        replace_play_queue(&mut state, vec![next.clone(), current.clone()], 1);
        let old_entry = state.entries[1].clone();
        state.preview_source_entry = Some(old_entry.clone());
        replace_queued_tracks(&mut state, vec![current.clone(), next.clone()], true);
        assert_ne!(state.entries[0], old_entry);
        assert_eq!(state.preview_source_entry.as_ref(), state.entries.first());
        assert_eq!(state.queue[0], current);

        // A normal replacement of the same recording must not inherit audition.
        replace_queued_tracks(&mut state, vec![current.clone()], false);
        assert!(state.preview_source_entry.is_none());

        state.preview_source_entry = Some(state.entries[0].clone());
        replace_queued_tracks(&mut state, vec![next.clone()], true);
        assert!(state.preview_source_entry.is_none());

        // An audition owned by a different occurrence cannot follow the current.
        replace_queued_tracks(&mut state, vec![current.clone(), next], false);
        state.preview_source_entry = Some(state.entries[1].clone());
        replace_queued_tracks(&mut state, vec![current], true);
        assert!(state.preview_source_entry.is_none());
    }

    #[test]
    fn replacing_unloaded_queue_discards_the_previous_tracks_diagnostics() {
        let current = Track {
            id: "old".into(),
            ..Track::default()
        };
        let next = Track {
            id: "new".into(),
            ..Track::default()
        };
        let mut state = State::default();
        replace_play_queue(&mut state, vec![current.clone()], 0);
        begin_operation(
            &mut state,
            Some("native-old"),
            "startup",
            Instant::now(),
            None,
            None,
            None,
        );
        state.first_audio_ms = Some(100);
        state.source_ready_ms = Some(50);
        state.operation_first_audio_ms = Some(100);
        state.operation_source_ready_ms = Some(50);
        state.seek_operation_id = Some("seek-old".into());
        state.seek_operation_received_at = Some(Instant::now());
        state.decoder_diagnostics = Some(DecoderDiagnostics {
            startup_reserve: None,
            failed_native_attempt: None,
            decoder_kind: "ffmpeg".into(),
            codec_hint: None,
            opened: None,
            content_type: None,
            input_content_length: None,
            content_range_total: None,
            bytes_read: 0,
            bytes_received: 100,
            sample_rate: 44100,
            channels: 2,
            total_duration_seconds: Some(3722.),
            reader_setup_ms: None,
            decoder_setup_ms: None,
            first_decoded_block_ms: Some(50),
            reader_reused: false,
            decoder_reused: false,
        });

        replace_queued_tracks(&mut state, vec![current, next.clone()], true);
        let retained = state.snapshot(true, false);
        assert_eq!(retained["diagnostics"]["operationId"], "native-old");
        assert_eq!(
            retained["diagnostics"]["decoder"]["totalDurationSeconds"],
            3722.
        );

        replace_queued_tracks(&mut state, vec![next], false);
        let replaced = state.snapshot(true, false);
        assert_eq!(replaced["trackId"], "new");
        for field in [
            "operationId",
            "seekOperationId",
            "sourceReadyMs",
            "firstAudioMs",
            "decoder",
        ] {
            assert!(replaced["diagnostics"][field].is_null(), "{field}");
        }
        assert_eq!(replaced["diagnostics"]["operationTrace"], json!([]));
        assert_eq!(replaced["diagnostics"]["seekTrace"], json!([]));
    }

    #[test]
    fn new_play_queue_honors_enabled_shuffle_and_preserves_selected_occurrence() {
        let tracks: Vec<_> = (0..64)
            .map(|i| Track {
                id: format!("track-{i}"),
                ..Track::default()
            })
            .collect();
        let mut state = State::default();
        replace_play_queue(&mut state, tracks.clone(), 3);
        assert_eq!(
            state.queue.iter().map(|t| &t.id).collect::<Vec<_>>(),
            tracks.iter().map(|t| &t.id).collect::<Vec<_>>()
        );
        assert_eq!(state.queue_revision, 1);
        state.shuffle = true;
        replace_play_queue(&mut state, tracks.clone(), 3);
        assert_eq!(state.index, 3);
        assert!(state.shuffle);
        assert_eq!(state.queue_revision, 2);
        assert_eq!(
            state.queue[..4].iter().map(|t| &t.id).collect::<Vec<_>>(),
            tracks[..4].iter().map(|t| &t.id).collect::<Vec<_>>()
        );
        assert_ne!(
            state.queue[4..].iter().map(|t| &t.id).collect::<Vec<_>>(),
            tracks[4..].iter().map(|t| &t.id).collect::<Vec<_>>()
        );
        let mut ids = state.queue.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        ids.sort();
        let mut expected = tracks.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        expected.sort();
        assert_eq!(ids, expected);
        let mut entries = state.entries.clone();
        entries.sort();
        entries.dedup();
        assert_eq!(entries.len(), tracks.len());
    }

    #[test]
    fn shuffle_keeps_occurrence_ids_attached_to_tracks_and_leaves_history_untouched() {
        let mut state = State::default();
        state.queue = (0..64)
            .map(|i| Track {
                id: format!("track-{i}"),
                ..Track::default()
            })
            .collect();
        state.entries = state
            .queue
            .iter()
            .map(|t| format!("occurrence-{}", t.id))
            .collect();
        state.index = 3;
        shuffle_upcoming(&mut state);
        for (track, entry) in state.queue.iter().zip(&state.entries) {
            assert_eq!(entry, &format!("occurrence-{}", track.id));
        }
        assert_eq!(state.queue[3].id, "track-3");
        assert_eq!(state.queue[0].id, "track-0");
        assert_ne!(state.queue[4].id, state.queue[5].id);
    }

    #[test]
    fn shuffle_off_restores_remaining_occurrences_after_advancing_and_restarting() {
        let tracks = (0..12)
            .map(|index| Track {
                id: "duplicate-recording".into(),
                title: format!("occurrence-{index}"),
                ..Track::default()
            })
            .collect::<Vec<_>>();
        let mut state = State::default();
        replace_play_queue(&mut state, tracks.clone(), 1);
        let order = state.entries.clone();
        set_queue_shuffle(&mut state, true);
        state.index = 4;
        state.position = 71.;
        let played = state.entries[..=state.index].to_vec();
        let (queue, mut session) = state.backup_checkpoint_values();
        merge_persisted_queue(&mut session, &queue).unwrap();
        let mut restored = State::default();
        restore_state(&mut restored, &session).unwrap();
        let revision = restored.queue_revision;
        set_queue_shuffle(&mut restored, false);

        let mut expected = played.clone();
        expected.extend(order.iter().filter(|id| !played.contains(id)).cloned());
        assert_eq!(restored.entries, expected);
        for (track, id) in restored.queue.iter().zip(&restored.entries) {
            let original = order.iter().position(|entry| entry == id).unwrap();
            assert_eq!(track.title, tracks[original].title);
        }
        assert_eq!(restored.index, 4);
        assert_eq!(restored.position, 71.);
        assert!(!restored.shuffle);
        assert_eq!(restored.queue_revision, revision + 1);
        assert!(restored
            .queue_checkpoint_value()
            .get("unshuffledEntryIds")
            .is_none());
    }

    #[test]
    fn shuffle_off_preserves_new_play_next_and_appended_entries_and_does_not_restore_removals() {
        let mut state = State::default();
        replace_play_queue(&mut state, vec![Track::default(); 5], 0);
        let order = state.entries.clone();
        set_queue_shuffle(&mut state, true);
        let removed = state.entries.iter().position(|id| id == &order[2]).unwrap();
        remove_queue_occurrences(&mut state, &[removed], None).unwrap();
        state.queue.insert(1, Track::default());
        state.entries.insert(1, "play-next".into());
        remember_shuffle_insertions(&mut state, 1, 1, true);
        state.queue.push(Track::default());
        state.entries.push("appended".into());
        let at = state.entries.len() - 1;
        remember_shuffle_insertions(&mut state, at, 1, false);
        mark_queue_changed(&mut state);
        set_queue_shuffle(&mut state, false);
        assert_eq!(
            state.entries,
            [
                order[0].as_str(),
                "play-next",
                order[1].as_str(),
                order[3].as_str(),
                order[4].as_str(),
                "appended"
            ]
        );
    }

    #[test]
    fn shuffle_off_retains_an_explicit_move_when_the_other_entries_return_to_original_order() {
        let mut state = State::default();
        replace_play_queue(&mut state, vec![Track::default(); 5], 0);
        let order = state.entries.clone();
        state.shuffle = true;
        state.unshuffled_entries = Some(order.clone());
        state.entries.swap(1, 3);
        reorder_queue_state(&mut state, 4, 2, None).unwrap();
        set_queue_shuffle(&mut state, false);
        assert_eq!(
            state.entries,
            [
                order[0].as_str(),
                order[1].as_str(),
                order[4].as_str(),
                order[2].as_str(),
                order[3].as_str()
            ]
        );
    }

    fn youtube_handoff_fixture() -> (Track, Candidate) {
        let track = Track {
            id: "youtube:6MAzUT1YhWE".into(),
            provider: "youtube".into(),
            provider_id: "6MAzUT1YhWE".into(),
            source_url: "https://www.youtube.com/watch?v=6MAzUT1YhWE".into(),
            title: "Rooftop Live".into(),
            duration_seconds: Some(6128.0),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:6MAzUT1YhWE".into(),
            provider: "youtube".into(),
            url: track.source_url.clone(),
            title: track.title.clone(),
            ..Candidate::default()
        };
        (track, candidate)
    }

    fn resolved_handoff_fixture() -> ResolvedSourceHandoff {
        let track = Track {
            id: "spotify:recording-1".into(),
            provider: "spotify".into(),
            provider_id: "recording-1".into(),
            title: "Fixture recording".into(),
            duration_seconds: Some(240.0),
            ..Track::default()
        };
        ResolvedSourceHandoff {
            handoff_id: uuid::Uuid::new_v4().to_string(),
            source_handle: uuid::Uuid::new_v4().to_string(),
            source_generation: 12,
            seek_serial: 3,
            target_position: 120.0,
            tracks: vec![track],
            entry_ids: vec!["occurrence-1".into()],
            index: 0,
            session_id: "session-1".into(),
            entry_id: "occurrence-1".into(),
            paused: false,
            volume: 0.8,
            repeat: "off".into(),
            shuffle: false,
            recorded: false,
        }
    }

    fn pending_source_fixture(
        generation: u64,
        request_track: &Track,
        expires_at: Instant,
    ) -> PendingNativeSource {
        PendingNativeSource {
            source_generation: generation,
            request_track: request_track.clone(),
            explicit_source: false,
            matching_level: burrata_providers::recording_match::MatchLevel::Balanced,
            expires_at,
            resolved: burrata_providers::playback_sources::ResolvedSource {
                origin: burrata_providers::playback_sources::ResolvedSourceOrigin::Existing,
                source: crate::native_output::AudioSource {
                    input: "http://127.0.0.1/fixture".into(),
                    ffmpeg: "ffmpeg".into(),
                    headers: vec![],
                    decoder_hint: None,
                    cenc: None,
                    transport: Default::default(),
                },
                candidate: None,
                quality: serde_json::json!({"matchLevel":"balanced"}),
                station: None,
                duration: Some(240.0),
            },
        }
    }

    #[test]
    fn resolved_source_handoff_binds_generation_track_expiry_and_one_use_handle() {
        let handoff = resolved_handoff_fixture();
        let now = Instant::now();
        let track = &handoff.tracks[0];
        let current = pending_source_fixture(12, track, now + Duration::from_secs(1));
        assert!(pending_source_owner_matches(&current, &handoff, track, now));

        let stale_generation = pending_source_fixture(11, track, now + Duration::from_secs(1));
        assert!(!pending_source_owner_matches(
            &stale_generation,
            &handoff,
            track,
            now
        ));
        let mut changed_track = track.clone();
        changed_track.artist = "Changed artist".into();
        let stale_track = pending_source_fixture(12, &changed_track, now + Duration::from_secs(1));
        assert!(!pending_source_owner_matches(
            &stale_track,
            &handoff,
            track,
            now
        ));
        let mut mutable_library_fields = track.clone();
        mutable_library_fields.favorite = true;
        mutable_library_fields.local_availability = "available".into();
        let retained =
            pending_source_fixture(12, &mutable_library_fields, now + Duration::from_secs(1));
        assert!(pending_source_owner_matches(
            &retained, &handoff, track, now
        ));
        let expired = pending_source_fixture(12, track, now);
        assert!(!pending_source_owner_matches(
            &expired, &handoff, track, now
        ));

        let mut registry = HashMap::new();
        registry.insert(handoff.source_handle.clone(), current);
        assert!(take_pending_native_source(&mut registry, &handoff.source_handle, now).is_some());
        assert!(take_pending_native_source(&mut registry, &handoff.source_handle, now).is_none());
        assert!(registry.is_empty());

        registry.insert(
            handoff.source_handle.clone(),
            pending_source_fixture(12, track, now),
        );
        assert!(take_pending_native_source(&mut registry, &handoff.source_handle, now).is_none());
        assert!(registry.is_empty());
    }

    #[test]
    fn pending_native_source_purge_releases_only_superseded_generations() {
        let now = Instant::now();
        let track = Track {
            id: "monochrome:purge-test".into(),
            ..Track::default()
        };
        let mut registry = HashMap::new();
        registry.insert(
            "old".into(),
            pending_source_fixture(7, &track, now + Duration::from_secs(1)),
        );
        registry.insert(
            "current".into(),
            pending_source_fixture(8, &track, now + Duration::from_secs(1)),
        );
        registry.insert(
            "future".into(),
            pending_source_fixture(9, &track, now + Duration::from_secs(1)),
        );

        assert_eq!(purge_pending_native_sources_older_than(&mut registry, 8), 1);
        assert!(!registry.contains_key("old"));
        assert!(registry.contains_key("current"));
        assert!(registry.contains_key("future"));
        assert_eq!(
            purge_pending_native_sources_older_than(&mut registry, 10),
            2
        );
        assert!(registry.is_empty());
    }

    #[test]
    fn native_handoff_track_binding_covers_identity_evidence_not_library_state() {
        let expected = Track {
            id: "monochrome:recording-1".into(),
            provider: "monochrome".into(),
            provider_id: "recording-1".into(),
            source_url: "https://media.example/recording".into(),
            artist: "Artist".into(),
            title: "Recording".into(),
            version: Some("Live".into()),
            duration_seconds: Some(240.0),
            isrc: Some("USAAA0000001".into()),
            provenance: serde_json::json!({"recordingContext":{"authority":"catalog","isrc":"USAAA0000001"}}),
            ..Track::default()
        };
        let mut changed = expected.clone();
        changed.title = "Different recording".into();
        assert!(!native_handoff_track_identity_matches(&expected, &changed));
        changed = expected.clone();
        changed.duration_seconds = Some(241.0);
        assert!(!native_handoff_track_identity_matches(&expected, &changed));
        changed = expected.clone();
        changed.provenance["recordingContext"]["authority"] = serde_json::json!("unverified");
        assert!(!native_handoff_track_identity_matches(&expected, &changed));
        changed = expected.clone();
        changed.favorite = true;
        changed.local_availability = "available".into();
        changed.artwork_url = Some("https://img.example/cover".into());
        assert!(native_handoff_track_identity_matches(&expected, &changed));
    }

    #[test]
    fn native_handoff_rejects_missing_unknown_or_changed_matching_level() {
        let make = |level: &str| burrata_providers::playback_sources::ResolvedSource {
            origin: burrata_providers::playback_sources::ResolvedSourceOrigin::Existing,
            source: crate::native_output::AudioSource {
                input: String::new(),
                ffmpeg: Default::default(),
                headers: vec![],
                decoder_hint: None,
                cenc: None,
                transport: Default::default(),
            },
            candidate: None,
            quality: serde_json::json!({"matchLevel":level}),
            station: None,
            duration: None,
        };
        assert_eq!(
            resolved_match_level(&make("exact")),
            Some(burrata_providers::recording_match::MatchLevel::Exact)
        );
        assert_eq!(
            resolved_match_level(&make("balanced")),
            Some(burrata_providers::recording_match::MatchLevel::Balanced)
        );
        assert_eq!(
            resolved_match_level(&make("flexible")),
            Some(burrata_providers::recording_match::MatchLevel::Flexible)
        );
        assert_eq!(resolved_match_level(&make("strict")), None);
        assert_eq!(resolved_match_level(&make("")), None);
        assert_eq!(
            resolved_match_level(&make("balanced")),
            Some(burrata_providers::recording_match::MatchLevel::Balanced)
        );
        assert_ne!(
            resolved_match_level(&make("balanced")),
            Some(burrata_providers::recording_match::MatchLevel::Exact)
        );
        let source = pending_source_fixture(
            1,
            &Track::default(),
            Instant::now() + Duration::from_secs(1),
        );
        assert!(pending_source_policy_matches(
            &source,
            burrata_providers::recording_match::MatchLevel::Balanced
        ));
        assert!(!pending_source_policy_matches(
            &source,
            burrata_providers::recording_match::MatchLevel::Exact
        ));
    }

    #[test]
    fn resolved_source_handoff_rejects_queue_occurrence_mismatch() {
        let mut handoff = resolved_handoff_fixture();
        assert_eq!(
            validate_resolved_handoff_occurrence(&handoff)
                .unwrap()
                .id
                .as_str(),
            handoff.tracks[0].id.as_str()
        );
        handoff.entry_id = "different-occurrence".into();
        assert!(validate_resolved_handoff_occurrence(&handoff).is_err());
        handoff.entry_id = "occurrence-1".into();
        let duplicate_track = handoff.tracks[0].clone();
        handoff.tracks.push(duplicate_track);
        handoff.entry_ids.push("occurrence-1".into());
        assert!(validate_resolved_handoff_occurrence(&handoff).is_err());
    }

    #[test]
    fn webview_handoff_requires_same_full_youtube_video_and_valid_seek_position() {
        let (track, candidate) = youtube_handoff_fixture();
        assert_eq!(
            exact_handoff_youtube_id(&track, &candidate, 1800.0),
            Some("6MAzUT1YhWE")
        );

        let mut mismatched = candidate.clone();
        mismatched.url = "https://www.youtube.com/watch?v=aaaaaaaaaaa".into();
        assert!(exact_handoff_youtube_id(&track, &mismatched, 1800.0).is_none());

        let mut excerpt = track.clone();
        excerpt.playback_range = Some(burrata_core::models::PlaybackRange {
            parent_track_id: track.id.clone(),
            chapter_id: "excerpt".into(),
            source_url: track.source_url.clone(),
            start_time: 100.0,
            end_time: 200.0,
            parent_title: track.title.clone(),
            parent_duration_seconds: track.duration_seconds,
        });
        assert!(exact_handoff_youtube_id(&excerpt, &candidate, 150.0).is_none());
        assert!(exact_handoff_youtube_id(&track, &candidate, 6128.0).is_none());
        assert!(exact_handoff_youtube_id(&track, &candidate, f64::NAN).is_none());
    }

    #[test]
    fn stale_frontend_stop_cannot_stop_a_different_handoff_owner() {
        assert!(handoff_stop_is_owned("handoff-a", Some("handoff-a")));
        assert!(!handoff_stop_is_owned("handoff-a", Some("handoff-b")));
        assert!(!handoff_stop_is_owned("handoff-a", None));
    }

    #[test]
    fn next_preparation_diagnostic_window_is_bounded_to_thirty_or_forty_five_seconds() {
        assert_eq!(preparation_window_seconds(Some("30")), 30.);
        assert_eq!(preparation_window_seconds(Some("45")), 45.);
        for invalid in [
            None,
            Some("0"),
            Some("-1"),
            Some("60"),
            Some("NaN"),
            Some("45.0"),
            Some(" 45"),
        ] {
            assert_eq!(preparation_window_seconds(invalid), 30.);
        }
    }

    fn preparation_fixture() -> (State, PreloadPreparationOwner, watch::Receiver<bool>) {
        let mut state = State::default();
        let track = Track {
            id: "same-recording".into(),
            title: "Repeated recording".into(),
            ..Track::default()
        };
        state.queue = vec![track.clone(), track];
        state.entries = vec!["current-occurrence".into(), "next-occurrence".into()];
        state.status = "playing".into();
        state.generation = 41;
        state.generation_counter = 41;
        state.output_ready = true;
        state.offset = 5.;
        let (cancel, receiver) = watch::channel(false);
        state.preload_cancel = Some(cancel.clone());
        let owner = PreloadPreparationOwner {
            generation: 41,
            index: 1,
            entry: "next-occurrence".into(),
            cancel,
        };
        (state, owner, receiver)
    }

    #[test]
    fn only_the_playing_queues_immediate_next_song_can_ask_in_the_last_thirty_seconds() {
        let (mut state, owner, _receiver) = preparation_fixture();
        state.queue[1].id = "next".into();
        state.queue.push(Track {
            id: "third".into(),
            ..Track::default()
        });
        state.entries.push("third-entry".into());
        state.duration = 180.;
        state.position = 149.9;
        assert!(!may_ask_for_next(&state, &owner, "next"));
        state.position = 150.;
        assert!(may_ask_for_next(&state, &owner, "next"));
        let third = PreloadPreparationOwner {
            index: 2,
            entry: state.entries[2].clone(),
            ..owner.clone()
        };
        assert!(!may_ask_for_next(&state, &third, "third"));
        state.status = "paused".into();
        assert!(!may_ask_for_next(&state, &owner, "next"));
        state.status = "playing".into();
        state.position = 0.;
        state.duration = 19.;
        assert!(may_ask_for_next(&state, &owner, "next"));
        state.duration = 0.;
        assert!(!may_ask_for_next(&state, &owner, "next"));
        state.duration = 19.;
        state.queue.swap(1, 2);
        state.entries.swap(1, 2);
        assert!(!may_ask_for_next(&state, &owner, "next"));
    }

    fn replace_preparation(state: &mut State) -> PreloadPreparationOwner {
        let (cancel, _) = watch::channel(false);
        state.preload_cancel = Some(cancel.clone());
        PreloadPreparationOwner {
            generation: state.generation,
            index: 1,
            entry: state.entries[1].clone(),
            cancel,
        }
    }

    /// Two consecutive rows with their own YouTube videos: the engine sees the
    /// next row as a direct own source (no search warm-up), and its prepared
    /// source is what the handoff receives, only for the current owner.
    #[test]
    fn next_row_with_own_youtube_video_hands_off_its_prepared_source() {
        let (mut state, owner, _receiver) = preparation_fixture();
        let row = |id: &str| Track {
            id: format!("youtube:{id}"),
            provider: "youtube".into(),
            provider_id: id.into(),
            source_url: format!("https://www.youtube.com/watch?v={id}"),
            title: id.into(),
            duration_seconds: Some(200.),
            ..Track::default()
        };
        state.queue = vec![row("aaaaaaaaaaa"), row("bbbbbbbbbbb")];
        assert!(burrata_providers::playback_sources::known_direct_youtube_source(&state.queue[0]));
        assert!(
            burrata_providers::playback_sources::known_direct_youtube_source(&state.queue[1]),
            "the warm-up that only identity-less rows need is skipped"
        );
        assert_eq!(owner.index, 1);
        assert_eq!(preload_entry(&state, owner.index), Some(&owner.entry));
        assert_eq!(
            finish_preload_resolution(&mut state, &owner, Ok("prepared:bbbbbbbbbbb")),
            Some("prepared:bbbbbbbbbbb")
        );
        // After the user skips elsewhere the same preparation is stale.
        state.generation += 1;
        assert!(
            finish_preload_resolution(&mut state, &owner, Ok("prepared:bbbbbbbbbbb")).is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn silent_preload_retry_releases_only_its_slot() {
        let (mut state, owner, cancel) = preparation_fixture();
        let (_tx, mut updates) = watch::channel(Value::Null);
        let start = tokio::time::Instant::now();
        let retry = wait_for_preload_retry(
            start + Duration::from_secs(20),
            &mut updates,
            cancel,
            || Some(Some(20.)),
        );
        assert!(!tokio::time::timeout(Duration::from_secs(18), retry)
            .await
            .unwrap());
        assert!((Duration::from_secs(17)..Duration::from_secs(18)).contains(&start.elapsed()));
        finish_preload_resolution::<()>(&mut state, &owner, Err("timeout".into()));
        assert!(state.preload_cancel.is_none());
        let replacement = replace_preparation(&mut state);
        finish_preload_resolution::<()>(&mut state, &owner, Err("late".into()));
        assert!(preload_preparation_is_current(&state, &replacement));
    }

    #[test]
    fn preload_completion_rechecks_cancel_and_owner_at_the_publication_boundary() {
        for success in [false, true] {
            let (mut state, old, old_receiver) = preparation_fixture();
            assert!(preload_preparation_is_current(&state, &old));
            // Resolve has already completed and the old task is about to lock
            // State. Pause/resume can replace its owner without changing this
            // generation, occurrence, or final playing status.
            let result = if success {
                Ok("old-source")
            } else {
                Err("old-network-error".into())
            };
            state.status = "paused".into();
            cancel_preload_state(&mut state);
            assert!(*old_receiver.borrow());
            state.status = "playing".into();
            let replacement = replace_preparation(&mut state);
            assert!(finish_preload_resolution(&mut state, &old, result).is_none());
            assert!(state
                .preload_cancel
                .as_ref()
                .unwrap()
                .same_channel(&replacement.cancel));
            assert!(preload_preparation_is_current(&state, &replacement));
            assert_eq!(
                finish_preload_resolution(&mut state, &replacement, Ok("replacement-source")),
                Some("replacement-source")
            );
        }
    }

    #[test]
    fn settings_change_fences_unresolved_preload_before_late_source_publication() {
        let (mut unchanged, unchanged_owner, unchanged_receiver) = preparation_fixture();
        assert!(!fence_unresolved_preload_for_settings_change(
            &mut unchanged,
            false
        ));
        assert!(!*unchanged_receiver.borrow());
        assert!(preload_preparation_is_current(&unchanged, &unchanged_owner));

        let (mut changed, old_owner, old_receiver) = preparation_fixture();
        assert!(changed.preload.is_none());
        // This executes the state-lock fence before the resolver can reacquire
        // State to install its source or append the native PCM queue.
        assert!(fence_unresolved_preload_for_settings_change(
            &mut changed,
            true
        ));
        assert!(*old_receiver.borrow());
        assert!(!preload_preparation_is_current(&changed, &old_owner));
        assert!(finish_preload_resolution(&mut changed, &old_owner, Ok("stale-source")).is_none());
        assert!(changed.preload.is_none());
        assert!(changed.preload_cancel.is_none());

        let replacement = replace_preparation(&mut changed);
        assert!(preload_preparation_is_current(&changed, &replacement));
        assert!(finish_preload_resolution(
            &mut changed,
            &old_owner,
            Err::<&str, _>("late old failure".into())
        )
        .is_none());
        assert!(changed
            .preload_cancel
            .as_ref()
            .unwrap()
            .same_channel(&replacement.cancel));
    }

    #[test]
    fn preload_channel_identity_fences_an_abandoned_owner_even_without_a_cancel_signal() {
        let (mut state, old, receiver) = preparation_fixture();
        let replacement = replace_preparation(&mut state);
        assert!(!*receiver.borrow());
        assert!(!preload_preparation_is_current(&state, &old));
        assert!(
            finish_preload_resolution::<()>(&mut state, &old, Err("late failure".into())).is_none()
        );
        assert!(state
            .preload_cancel
            .as_ref()
            .unwrap()
            .same_channel(&replacement.cancel));
    }

    #[test]
    fn preload_failure_releases_only_its_current_slot_and_stale_occurrences_cannot_adopt() {
        let (mut state, owner, _) = preparation_fixture();
        assert!(finish_preload_resolution::<()>(
            &mut state,
            &owner,
            Err("temporary failure".into())
        )
        .is_none());
        assert!(
            state.preload_cancel.is_none(),
            "owned failure must allow a later preparation"
        );
        let replacement = replace_preparation(&mut state);
        state.entries[1] = "different-occurrence-of-same-recording".into();
        assert_eq!(state.queue[0].id, state.queue[1].id);
        assert!(
            finish_preload_resolution(&mut state, &replacement, Ok("old-occurrence-source"))
                .is_none()
        );
        assert!(state
            .preload_cancel
            .as_ref()
            .unwrap()
            .same_channel(&replacement.cancel));
    }

    fn attach_ready_preload(state: &mut State, old: &PreloadPreparationOwner) {
        state.preload = Some(Preloaded {
            handoff: PreloadHandoff::default(),
            buffered_audio: None,
            preparation_trace: None,
            generation: 42,
            index: 1,
            entry: old.entry.clone(),
            candidate: None,
            quality: json!({}),
            duration: Some(60.),
            steady_http_stream: false,
            offset: 0.,
            end: None,
            loudness_status: crate::loudness_manager::LoudnessStatus::off(),
            loudness_album_context: None,
            opus_decoder_capability: None,
            crossfade_seconds: None,
        });
    }

    #[test]
    fn pause_after_entry_validation_reorder_and_removal_use_occurrence_identity() {
        let (mut state, owner, receiver) = preparation_fixture();
        for bad in [
            json!({}),
            json!({"entryId":42}),
            json!({"entryId":""}),
            json!({"entryId":"same-recording"}),
        ] {
            assert!(state.set_pause_after(&bad).is_err());
        }
        state.queue[1].provider = "radio".into();
        let mark = json!({"entryId":owner.entry});
        assert!(state.set_pause_after(&mark).is_err());
        state.queue[1] = state.queue[0].clone();
        state.queue.push(state.queue[0].clone());
        state.entries.push("third-copy".into());
        assert_eq!(state.set_pause_after(&mark), Ok(None));
        assert!(!*receiver.borrow());
        reorder_queue_state(&mut state, 1, 2, None).unwrap();
        assert_eq!(state.entries[2], owner.entry);
        assert_eq!(
            state.snapshot_page(true, 1, 2)["pauseAfterEntryId"],
            owner.entry
        );
        assert!(take_pause_successor(&mut state).is_none());
        remove_queue_occurrences(&mut state, &[2], None).unwrap();
        assert!(state.snapshot(true, false)["pauseAfterEntryId"].is_null());
        state
            .set_pause_after(&json!({"entryId":"third-copy"}))
            .unwrap();
        let copies = state.queue.clone();
        replace_play_queue(&mut state, copies, 0);
        assert!(state.pause_after_entry_id.is_none());
        assert!(state.set_pause_after(&mark).is_err());
    }

    #[test]
    fn pause_after_current_guard_rejects_a_previous_lap_without_replacing_the_marker() {
        let (mut state, _, _) = preparation_fixture();
        let current = "current-occurrence";
        let previous_lap = "next-occurrence";
        state.repeat = "all".into();
        state
            .set_pause_after(&json!({"entryId":current,"expectedEntryId":current}))
            .unwrap();
        for stale in [
            json!({"entryId":previous_lap,"expectedEntryId":previous_lap}),
            json!({"entryId":previous_lap,"expectedEntryId":current}),
            json!({"entryId":null,"expectedEntryId":current}),
            json!({"entryId":current,"expectedEntryId":null}),
        ] {
            assert!(state.set_pause_after(&stale).is_err());
            assert!(state.pause_after_current());
        }
        state
            .set_pause_after(&json!({"entryId":previous_lap}))
            .unwrap();
        assert_eq!(state.pause_after_entry_id.as_deref(), Some(previous_lap));
    }

    #[test]
    fn pause_after_withdraws_ready_or_pending_without_reviving_a_late_reader() {
        for ready in [false, true] {
            let (mut state, owner, receiver) = preparation_fixture();
            if ready {
                attach_ready_preload(&mut state, &owner);
            }
            let mark = json!({"entryId":"current-occurrence"});
            assert_eq!(state.set_pause_after(&mark), Ok(ready.then_some(42)));
            assert!(*receiver.borrow());
            assert!(state.preload.is_none());
            assert!(state.output_ready && state.status == "playing");
            assert!(finish_preload_resolution(&mut state, &owner, Ok("late")).is_none());
            state.set_pause_after(&json!({"entryId":null})).unwrap();
            assert!(!state.pause_after_current());
            let replacement = replace_preparation(&mut state);
            assert!(
                finish_preload_resolution(&mut state, &owner, Err::<(), _>("failed".into()))
                    .is_none()
            );
            assert!(preload_preparation_is_current(&state, &replacement));
        }
    }

    #[test]
    fn pause_after_clean_end_selects_once_without_resolution_or_radio_continuation() {
        for (current, repeat, expected) in
            [(0, "one", 1), (0, "off", 1), (1, "all", 0), (1, "off", 1)]
        {
            let (mut state, _, _) = preparation_fixture();
            state.index = current;
            state.repeat = repeat.into();
            state.session = "outgoing".into();
            state.recorded = true;
            state.position = 100.;
            let entry = state.entries[current].clone();
            state.set_pause_after(&json!({"entryId":entry})).unwrap();
            state.status = "paused".into();
            assert!(!finish_clean_eof(&mut state, 41, false));
            assert!(state.pause_after_current());
            state.status = "playing".into();
            assert!(!finish_clean_eof(&mut state, 40, false));
            assert!(finish_clean_eof(&mut state, 41, false));
            let index = take_pause_successor(&mut state).unwrap();
            assert_eq!(index, expected);
            select_paused_successor(&mut state, index);
            assert_eq!(state.status, "paused");
            assert_eq!(state.position, 0.);
            assert!(!state.output_ready && !state.natural_queue_end && !state.recorded);
            assert!(state.session.is_empty());
            assert_eq!(state.queue.len(), 2);
            assert_eq!(state.repeat, repeat);
            assert!(take_pause_successor(&mut state).is_none());
        }
    }

    #[test]
    fn a_song_ending_during_a_fade_leaves_the_next_one_paused_at_its_start() {
        // The next song, repeat-one skipped once, and the last of the queue.
        for (current, repeat, expected) in
            [(0, "off", 1), (0, "one", 1), (1, "all", 0), (1, "off", 1)]
        {
            let (mut state, _, _) = preparation_fixture();
            state.index = current;
            state.repeat = repeat.into();
            state.position = 100.;
            state.status = "playing".into();
            state.fading = Some(41);
            assert!(state.pause_at_end());
            assert!(finish_clean_eof(&mut state, 41, false));
            let index = take_pause_successor(&mut state).unwrap();
            assert_eq!(index, expected);
            select_paused_successor(&mut state, index);
            assert_eq!(state.status, "paused");
            assert_eq!(state.position, 0.);
            assert!(state.fading.is_none() && !state.natural_queue_end);
        }
        // A mark on a later entry is not used up, and an older fade is no pause.
        let (mut state, owner, _) = preparation_fixture();
        state
            .set_pause_after(&json!({"entryId":owner.entry}))
            .unwrap();
        state.fading = Some(41);
        take_pause_successor(&mut state).unwrap();
        assert_eq!(state.pause_after_entry_id.as_ref(), Some(&owner.entry));
        state.fading = Some(40);
        assert!(take_pause_successor(&mut state).is_none());
    }

    #[test]
    fn a_stream_that_fails_during_a_fade_pauses_instead_of_retrying() {
        let (mut state, _, _) = preparation_fixture();
        state.position = 17.;
        assert!(!pause_instead_of_retry(&mut state));
        assert_eq!(state.status, "playing");
        // A fade left over from an earlier song holds nothing back.
        state.fading = Some(40);
        assert!(!pause_instead_of_retry(&mut state));
        state.fading = Some(41);
        assert!(pause_instead_of_retry(&mut state));
        assert_eq!(state.status, "paused");
        assert_eq!(state.position, 17.);
        assert!(state.fading.is_none());
    }

    #[test]
    fn pause_after_works_as_before_with_and_after_no_fade() {
        for called_off in [false, true] {
            let (mut state, _, _) = preparation_fixture();
            state.status = "playing".into();
            if called_off {
                let mut fading = None;
                crate::pause_fade::step(&mut fading, "pause", true, "playing", 41);
                crate::pause_fade::step(&mut fading, "resume", false, "playing", 41);
                state.fading = fading;
            }
            // No mark: the song's end pauses nothing.
            assert!(!state.pause_at_end());
            assert!(take_pause_successor(&mut state).is_none());
            let entry = state.entries[0].clone();
            state.set_pause_after(&json!({ "entryId": entry })).unwrap();
            assert!(finish_clean_eof(&mut state, 41, false));
            assert_eq!(take_pause_successor(&mut state), Some(1));
            assert!(state.pause_after_entry_id.is_none());
        }
    }

    #[test]
    fn an_output_change_during_a_fade_keeps_the_player_paused() {
        let (mut state, _, _) = preparation_fixture();
        state.fading = Some(41);
        assert!(apply_device_lost(&mut state, 41, 17., "fixture"));
        assert_eq!(state.status, "paused");
        assert!(state.fading.is_none());
    }

    #[test]
    fn pause_after_clears_an_unreachable_marker_at_natural_queue_exhaustion() {
        let (mut state, owner, _) = preparation_fixture();
        state
            .set_pause_after(&json!({"entryId":owner.entry}))
            .unwrap();
        reorder_queue_state(&mut state, 1, 0, None).unwrap();
        assert_eq!(state.pause_after_entry_id.as_ref(), Some(&owner.entry));
        assert!(take_pause_successor(&mut state).is_none());
        assert!(is_natural_queue_end(
            state.queue.len(),
            state.index,
            &state.repeat,
            true
        ));

        finish_queue(&mut state, true);
        assert!(state.pause_after_entry_id.is_none());
        assert!(state.natural_queue_end);
        assert_eq!(state.status, "ended");
    }

    #[test]
    fn pause_after_rejects_outgoing_overlap_and_seek_without_audio_is_not_a_natural_end() {
        let (mut state, owner, _) = preparation_fixture();
        state.crossfade_transition = Some(NativeCrossfadeTransition {
            from_generation: 41,
            to_generation: 42,
            from_entry: state.entries[0].clone(),
            to_entry: owner.entry.clone(),
            progress: 0.2,
        });
        let outgoing = json!({"entryId":"current-occurrence"});
        assert!(state.set_pause_after(&outgoing).is_err());
        state.index = 1;
        state.generation = 42;
        state
            .set_pause_after(&json!({"entryId":owner.entry}))
            .unwrap();
        assert!(state.crossfade_transition.is_some());
        assert!(state.set_pause_after(&outgoing).is_err());
        state.status = "buffering".into();
        state.pending_seek_generation = Some(42);
        assert!(finish_clean_eof(&mut state, 42, true));
        assert!(take_pause_successor(&mut state).is_none());
    }

    #[test]
    fn preload_active_device_loss_cancels_reader_and_releases_reconnect_preparation() {
        let (mut state, old, receiver) = preparation_fixture();
        attach_ready_preload(&mut state, &old);
        let event = OutputEvent::DeviceLost {
            generation: 41,
            position: 17.,
            reason: "fixture device removed".into(),
        };
        let OutputEvent::DeviceLost {
            generation,
            position,
            reason,
        } = event
        else {
            unreachable!()
        };
        assert!(apply_device_lost(&mut state, generation, position, &reason));
        assert!(*receiver.borrow());
        assert!(state.preload.is_none());
        assert!(state.preload_cancel.is_none());
        assert_eq!(state.position, 12.);
        assert_eq!(state.status, "buffering");
        assert!(!state.output_ready);
        // Reconnected Started keeps the current generation but must be able to
        // acquire a new speculative owner, rather than keeping a stranded slot.
        state.status = "playing".into();
        let replacement = replace_preparation(&mut state);
        assert!(preload_preparation_is_current(&state, &replacement));
        assert!(finish_preload_resolution(&mut state, &old, Ok("discarded-reader")).is_none());
        assert!(preload_preparation_is_current(&state, &replacement));
    }

    #[test]
    fn preload_stale_device_loss_preserves_new_owner_and_paused_state() {
        let (mut state, owner, receiver) = preparation_fixture();
        assert!(!apply_device_lost(&mut state, 40, 99., "old device"));
        assert!(!*receiver.borrow());
        assert!(preload_preparation_is_current(&state, &owner));
        assert_eq!(state.status, "playing");
        assert!(state.output_ready);
        state.status = "paused".into();
        assert!(apply_device_lost(&mut state, 41, 17., "current device"));
        assert_eq!(state.status, "paused");
        assert!(*receiver.borrow());
        assert!(state.preload_cancel.is_none());
        assert!(!state.output_ready);
    }

    #[tokio::test]
    async fn native_acceptance_commits_before_a_competing_command_can_replace_owner() {
        let commands = Arc::new(tokio::sync::Mutex::new(()));
        let owner = Arc::new(Mutex::new("first"));
        let receipt = Arc::new(Mutex::new(None));
        let command = commands.lock().await;
        let (attempting_tx, attempting_rx) = std::sync::mpsc::channel();
        let (replaced_tx, replaced_rx) = std::sync::mpsc::channel();
        let competitor_commands = commands.clone();
        let competitor_owner = owner.clone();
        let competitor = std::thread::spawn(move || {
            // Prove that this command attempted acquisition while acceptance
            // still owns the mutex, before allowing the commit to proceed.
            assert!(competitor_commands.try_lock().is_err());
            attempting_tx.send(()).unwrap();
            let _command = competitor_commands.blocking_lock();
            *competitor_owner.lock().unwrap() = "replacement";
            // The commit callback may have returned and dropped its receiver.
            let _ = replaced_tx.send(());
        });
        attempting_rx.recv().unwrap();
        let committed = receipt.clone();
        commit_queued_playback(
            &command,
            || json!({"queuedOperationId":*owner.lock().unwrap(),"queueEntryIds":["one","two"]}),
            Some(Box::new(move |full| {
                assert_eq!(full["queuedOperationId"], "first");
                assert!(replaced_rx.try_recv().is_err());
                *committed.lock().unwrap() = Some(full);
                Ok(())
            })),
        )
        .unwrap();
        assert_eq!(*owner.lock().unwrap(), "first");
        assert_eq!(
            receipt.lock().unwrap().as_ref().unwrap()["queueEntryIds"],
            json!(["one", "two"])
        );
        drop(command);
        competitor.join().unwrap();
        assert_eq!(*owner.lock().unwrap(), "replacement");
        assert_eq!(
            receipt.lock().unwrap().as_ref().unwrap()["queuedOperationId"],
            "first"
        );
    }

    #[tokio::test]
    async fn native_acceptance_rejection_does_not_publish_a_receipt() {
        use crate::queued_playback::{Registry, Status};

        let commands = tokio::sync::Mutex::new(());
        let command = commands.lock().await;
        let registry = Arc::new(Mutex::new(Registry::<Value>::new(4)));
        registry
            .lock()
            .unwrap()
            .begin("cancelled".into(), "transport".into(), vec!["track".into()])
            .unwrap();
        assert!(registry.lock().unwrap().cancel("cancelled").unwrap());
        let commit_registry = registry.clone();
        let result = commit_queued_playback(
            &command,
            || json!({"queuedOperationId":"cancelled"}),
            Some(Box::new(move |receipt| {
                if commit_registry
                    .lock()
                    .unwrap()
                    .accept("cancelled", "transport", receipt)
                {
                    Ok(())
                } else {
                    Err("operation was cancelled before commit".into())
                }
            })),
        );
        assert!(result.is_err());
        let operation = registry.lock().unwrap().get("cancelled").unwrap();
        assert_eq!(operation.status, Status::Cancelled);
        assert!(operation.receipt.is_none());
    }

    #[test]
    fn buffering_event_diagnostics_ignore_stale_generation_and_clear_on_new_track_and_seek() {
        let mut state = State::default();
        state.queue = vec![Track {
            id: "fixture".into(),
            title: "private title".into(),
            source_url: "https://secret.invalid/token".into(),
            ..Track::default()
        }];
        state.generation = 8;
        state.seek_serial = 3;
        state.status = "playing".into();
        let facts = || BufferingDiagnostics {
            reader_observed: true,
            network_reader: true,
            bytes_read: 123,
            downloaded_range_end: 456,
            download_progress_age_ms: Some(70),
            read_in_flight_ms: Some(20),
            max_read_ms: 9,
            seek_in_flight_ms: Some(30),
            max_seek_ms: 25,
            pcm_produced_samples: 4096,
            pcm_consumed_samples: 4096,
            synthetic_silence_samples: 50,
        };
        // Construct the real native event and use the same state handler as output_event.
        for generation in [7, 8] {
            let event = OutputEvent::Buffering {
                generation,
                diagnostics: Some(facts()),
            };
            let OutputEvent::Buffering {
                generation,
                diagnostics,
            } = event
            else {
                unreachable!()
            };
            let applied = apply_buffering_event(&mut state, generation, diagnostics);
            assert_eq!(applied, generation == 8);
            if generation == 7 {
                assert!(state.last_buffering.is_none());
                assert_eq!(state.buffering_count, 0);
            }
        }
        let value = state.snapshot(true, false)["diagnostics"]["lastBuffering"].clone();
        assert_eq!(value["generation"], 8);
        assert_eq!(value["seekSerial"], 3);
        assert_eq!(value["stream"]["bytesRead"], 123);
        assert!(value["stream"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v.is_number() || v.is_boolean() || v.is_null()));
        let encoded = serde_json::to_string(&value).unwrap();
        assert!(!encoded.contains("private"));
        assert!(!encoded.contains("secret"));
        assert!(!encoded.contains("http"));
        clear_current_source_failure(&mut state); // Existing new-track/queue reset boundary.
        assert!(state.last_buffering.is_none());
        assert!(apply_buffering_event(&mut state, 8, Some(facts())));
        record_seek_context(&mut state, None, Instant::now(), None, None, None);
        assert!(state.last_buffering.is_none());
        // Source-less initial Buffering doesn't invent runtime facts.
        assert!(apply_buffering_event(&mut state, 8, None));
        assert!(state.last_buffering.is_none());
    }

    #[test]
    fn paused_ready_storage_fault_requires_a_real_retry_not_resume_of_removed_output() {
        let mut state = State::default();
        state.queue = vec![Track {
            id: "paused-current".into(),
            ..Track::default()
        }];
        state.entries = vec!["paused-occurrence".into()];
        state.status = "paused".into();
        state.output_ready = true;
        state.position = 10.;
        let generation = state.generation;
        let fault = crate::native_output::storage_fault::Fault {
            operation: crate::native_output::storage_fault::Operation::Read,
            kind: crate::native_output::storage_fault::Kind::NoSpace,
        };
        assert!(apply_local_storage_failure(&mut state, generation, fault));
        assert_eq!(state.status, "failed");
        assert_eq!(state.resume_target(), (10., false, true));
        assert_eq!(state.entries[0], "paused-occurrence");
        // An actual cancelled operation cannot turn Pause into a failure.
        let (cancel, _) = watch::channel(true);
        state.status = "paused".into();
        state.cancel = Some(cancel);
        state.last_local_storage_failure = None;
        let generation = state.generation;
        assert!(!apply_local_storage_failure(&mut state, generation, fault));
        assert!(state.last_local_storage_failure.is_none());
    }

    #[test]
    fn local_storage_failure_retains_current_occurrence_without_source_recovery() {
        let mut state = State::default();
        state.queue = vec![
            Track {
                id: "current".into(),
                ..Track::default()
            },
            Track {
                id: "next".into(),
                ..Track::default()
            },
        ];
        state.entries = vec!["occurrence-one".into(), "occurrence-two".into()];
        state.status = "playing".into();
        state.position = 42.;
        state.generation = 7;
        state.generation_counter = 7;
        state.candidate = Some(Candidate {
            id: "same-signed-source".into(),
            ..Candidate::default()
        });
        let fault = crate::native_output::storage_fault::Fault {
            operation: crate::native_output::storage_fault::Operation::Write,
            kind: crate::native_output::storage_fault::Kind::QuotaExceeded,
        };
        assert!(apply_local_storage_failure(&mut state, 7, fault));
        assert_eq!(state.index, 0);
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.entries[0], "occurrence-one");
        assert_eq!(state.position, 42.);
        assert_eq!(state.candidate.as_ref().unwrap().id, "same-signed-source");
        assert_eq!(state.resume_target(), (42., false, true));
        assert_eq!(state.status, "failed");
        assert_eq!(state.recovery, 0);
        assert!(state.last_source_failure.is_none());
        assert!(state.last_skipped_track_failure.is_none());
        assert_eq!(
            state.snapshot(true, false)["diagnostics"]["lastLocalStorageFailure"]["kind"],
            "quotaExceeded"
        );
        assert!(!apply_local_storage_failure(&mut state, 7, fault));
        clear_current_source_failure(&mut state);
        assert!(state.last_local_storage_failure.is_none());
        for status in ["idle", "ended"] {
            state.status = status.into();
            let generation = state.generation;
            assert!(!apply_local_storage_failure(&mut state, generation, fault));
            assert!(state.last_local_storage_failure.is_none());
        }
    }

    #[test]
    fn recovery_facts_survive_restart_and_audio_without_exposing_free_form_metadata() {
        let mut state = State::default();
        state.generation = 7;
        state.seek_serial = 3;
        state.position = 12.35;
        state.operation_id = Some("native-start-1".into());
        state.seek_operation_id = Some("https://private.invalid/?token=secret".into());
        state.decoder_diagnostics = Some(DecoderDiagnostics {
            startup_reserve: None,
            failed_native_attempt: None,
            decoder_kind: "rodio".into(),
            codec_hint: Some("secret codec".into()),
            opened: None,
            content_type: Some("secret header".into()),
            input_content_length: Some(18_638_054),
            content_range_total: None,
            bytes_read: 24_576,
            bytes_received: 53_259,
            sample_rate: 44100,
            channels: 2,
            total_duration_seconds: Some(181.4),
            reader_setup_ms: None,
            decoder_setup_ms: None,
            first_decoded_block_ms: None,
            reader_reused: true,
            decoder_reused: true,
        });
        record_recovery_facts(&mut state, RecoveryTrigger::PrematureEnded);
        let facts = state.last_recovery.clone().unwrap();
        assert_eq!(facts["trigger"], "premature_ended");
        assert_eq!(facts["decoder"]["bytesRead"], 24_576);
        assert_eq!(facts["decoderEvidence"], "last_started_snapshot");
        assert!(facts["seekOperationId"].is_null());
        assert!(!facts.to_string().contains("secret"));
        assert!(!facts.to_string().contains("https://"));
        state.decoder_diagnostics.as_mut().unwrap().bytes_read = u64::MAX;
        state.decoder_diagnostics.as_mut().unwrap().decoder_kind = "secret unknown decoder".into();
        record_recovery_facts(&mut state, RecoveryTrigger::OutputFailed);
        let bounded = state.last_recovery.as_ref().unwrap();
        assert_eq!(bounded["decoder"]["bytesRead"], (1u64 << 53) - 1);
        assert_eq!(bounded["decoder"]["countersCapped"], true);
        assert_eq!(bounded["decoder"]["decoderKind"], "other");
        state.last_recovery = Some(facts.clone());
        state.generation = 8;
        state.decoder_diagnostics = None;
        note_audio_started(&mut state);
        assert_eq!(
            state.snapshot(true, false)["diagnostics"]["lastRecovery"],
            facts
        );
        clear_playback_failures(&mut state);
        assert!(state.last_recovery.is_none());
    }

    #[test]
    fn recovery_trigger_is_finite_and_counters_are_bounded() {
        let mut state = State::default();
        record_recovery_facts(&mut state, RecoveryTrigger::OutputFailed);
        assert_eq!(
            state.last_recovery.as_ref().unwrap()["trigger"],
            "output_failed"
        );
        record_recovery_facts(&mut state, RecoveryTrigger::SourceResolution);
        assert_eq!(
            state.last_recovery.as_ref().unwrap()["trigger"],
            "source_resolution"
        );
        assert!(state.last_recovery.as_ref().unwrap()["decoder"].is_null());
    }

    #[test]
    fn native_identification_ignores_position_only_updates_and_rejects_identity_changes() {
        let original = json!({
            "status":"playing", "trackId":"track-a", "entryId":"entry-a",
            "generation":7, "seekSerial":2, "position":20.0, "volume":0.8,
            "chapter":{"title":"first","startSeconds":0.0,"endSeconds":40.0}
        });
        let chapter = original["chapter"].clone();
        let mut position_only = original.clone();
        position_only["position"] = json!(31.0);
        position_only["volume"] = json!(0.4);
        assert!(native_identification_matches(
            &position_only,
            "track-a",
            "entry-a",
            7,
            2,
            &chapter
        ));
        for changed in [
            json!({"status":"paused", "trackId":"track-a", "entryId":"entry-a", "generation":7, "seekSerial":2, "chapter":{"title":"first","startSeconds":0.0,"endSeconds":40.0}}),
            json!({"status":"playing", "trackId":"track-b", "entryId":"entry-a", "generation":8, "seekSerial":2, "chapter":{"title":"first","startSeconds":0.0,"endSeconds":40.0}}),
            json!({"status":"playing", "trackId":"track-a", "entryId":"entry-b", "generation":7, "seekSerial":2, "chapter":{"title":"first","startSeconds":0.0,"endSeconds":40.0}}),
            json!({"status":"playing", "trackId":"track-a", "entryId":"entry-a", "generation":7, "seekSerial":3, "chapter":{"title":"first","startSeconds":0.0,"endSeconds":40.0}}),
            json!({"status":"playing", "trackId":"track-a", "entryId":"entry-a", "generation":7, "seekSerial":2, "chapter":{"title":"second","startSeconds":40.0,"endSeconds":80.0}}),
        ] {
            assert!(!native_identification_matches(
                &changed, "track-a", "entry-a", 7, 2, &chapter
            ));
        }
    }

    #[tokio::test]
    async fn completed_identification_job_false_channel_closure_cannot_mask_success() {
        use std::future::Future;
        use std::task::{Context, Waker};
        let registry = PlayingTrackIdentifications::default();
        let job = registry.begin(None).unwrap();
        let cancelled = job.cancellation();
        let (updates_tx, updates_rx) = watch::channel(json!({"status":"playing",
            "trackId":"a","entryId":"occurrence","generation":7,"seekSerial":2,"chapter":null}));
        let mut completed = tokio::spawn(async move {
            let _job = job;
            "recognized"
        });
        while !completed.is_finished() {
            tokio::task::yield_now().await;
        }
        assert!(!*cancelled.borrow());
        assert!(
            cancelled.has_changed().is_err(),
            "worker must already have removed its sender"
        );
        let mut invalidated = Box::pin(wait_for_native_identification_invalidation(
            cancelled,
            updates_rx,
            "a".into(),
            "occurrence".into(),
            7,
            2,
            Value::Null,
        ));
        // Force the previously failing order: poll invalidation AFTER registry
        // closure and BEFORE consuming the successful worker JoinHandle.
        let mut context = Context::from_waker(Waker::noop());
        assert!(invalidated.as_mut().poll(&mut context).is_pending());
        tokio::select! {
            reason = &mut invalidated => panic!("successful worker falsely invalidated: {reason}"),
            result = &mut completed => assert_eq!(result.unwrap(), "recognized"),
        }
        drop(updates_tx);
    }

    #[tokio::test]
    async fn false_cancellation_closure_keeps_playback_watch_active_and_true_cancel_wins() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        for ending in ["pause", "seek", "cancel"] {
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let original = json!({"status":"playing","trackId":"a","entryId":"occurrence",
                "generation":7,"seekSerial":2,"chapter":null});
            let (updates_tx, updates_rx) = watch::channel(original.clone());
            if ending == "cancel" {
                cancel_tx.send_replace(true);
            }
            drop(cancel_tx);
            let mut waiting = Box::pin(wait_for_native_identification_invalidation(
                cancel_rx,
                updates_rx,
                "a".into(),
                "occurrence".into(),
                7,
                2,
                Value::Null,
            ));
            let mut context = Context::from_waker(Waker::noop());
            if ending != "cancel" {
                assert!(
                    waiting.as_mut().poll(&mut context).is_pending(),
                    "false closure must neither cancel nor spin"
                );
                let mut changed = original;
                if ending == "pause" {
                    changed["status"] = json!("paused");
                } else {
                    changed["seekSerial"] = json!(3);
                }
                updates_tx.send_replace(changed);
            }
            let Poll::Ready(reason) = waiting.as_mut().poll(&mut context) else {
                panic!("real invalidation must complete");
            };
            assert_eq!(
                reason,
                if ending == "cancel" {
                    "Audio identification was cancelled"
                } else {
                    "Playback changed during identification"
                }
            );
        }
    }

    #[tokio::test]
    async fn native_identification_accepts_muted_playing_and_volume_changes_but_invalidates_pause_seek_and_cancel(
    ) {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let original = json!({"status":"playing","trackId":"track-a","entryId":"entry-a",
            "generation":7,"seekSerial":2,"volume":0.0,"chapter":null});
        assert!(native_identification_matches(
            &original,
            "track-a",
            "entry-a",
            7,
            2,
            &Value::Null
        ));
        for ending in ["pause", "seek", "cancel"] {
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let (updates_tx, updates_rx) = watch::channel(original.clone());
            let mut waiting = Box::pin(wait_for_native_identification_invalidation(
                cancel_rx,
                updates_rx,
                "track-a".into(),
                "entry-a".into(),
                7,
                2,
                Value::Null,
            ));
            let mut context = Context::from_waker(Waker::noop());
            assert!(waiting.as_mut().poll(&mut context).is_pending());
            for volume in [0.8, 0.0] {
                let mut changed = original.clone();
                changed["volume"] = json!(volume);
                updates_tx.send_replace(changed);
                assert!(waiting.as_mut().poll(&mut context).is_pending());
            }
            if ending == "cancel" {
                cancel_tx.send_replace(true);
            } else {
                let mut changed = original.clone();
                if ending == "pause" {
                    changed["status"] = json!("paused");
                } else {
                    changed["seekSerial"] = json!(3);
                }
                updates_tx.send_replace(changed);
            }
            let Poll::Ready(reason) = waiting.as_mut().poll(&mut context) else {
                panic!("identity change must invalidate immediately");
            };
            assert_eq!(
                reason,
                if ending == "cancel" {
                    "Audio identification was cancelled"
                } else {
                    "Playback changed during identification"
                }
            );
        }
    }

    #[test]
    fn radio_identification_ignores_song_metadata_but_rejects_changed_audio_identity() {
        let mut snapshot = json!({"status":"playing", "generation":7,
            "seekSerial":2, "trackId":"radio:nova", "revision":1,
            "radioNowPlaying":{"title":"old title"}});
        assert!(native_radio_identification_matches(&snapshot, "nova", 7, 2));
        snapshot["revision"] = json!(20);
        snapshot["radioNowPlaying"] = json!({"title":"new title"});
        assert!(native_radio_identification_matches(&snapshot, "nova", 7, 2));
        for changed in [
            json!({"status":"paused", "generation":7,"seekSerial":2,"trackId":"radio:nova"}),
            json!({"status":"playing", "generation":8,"seekSerial":2,"trackId":"radio:nova"}),
            json!({"status":"playing", "generation":7,"seekSerial":3,"trackId":"radio:nova"}),
            json!({"status":"playing", "generation":7,"seekSerial":2,"trackId":"radio:other"}),
        ] {
            assert!(!native_radio_identification_matches(&changed, "nova", 7, 2));
        }
    }

    #[test]
    fn native_identification_uses_available_chapter_excerpt_and_keeps_explicit_ranges() {
        assert_eq!(
            native_identification_capture_seconds(false, Some(10.0), 18.0).unwrap(),
            8.0
        );
        assert_eq!(
            native_identification_capture_seconds(false, Some(10.0), 21.0).unwrap(),
            11.0
        );
        assert_eq!(
            native_identification_capture_seconds(false, Some(10.0), 30.0).unwrap(),
            12.0
        );
        assert_eq!(
            native_identification_capture_seconds(true, Some(10.0), 18.0).unwrap(),
            12.0
        );
        assert!(native_identification_capture_seconds(false, Some(10.0), 12.99).is_err());
    }

    #[test]
    fn detection_intervals_are_normalized_to_the_shared_source_clock() {
        assert_eq!(
            source_absolute_detection_interval(12.0, 8.0, 300.0),
            Some((312.0, 8.0))
        );
        assert_eq!(
            source_absolute_detection_interval(12.0, 8.0, 0.0),
            Some((12.0, 8.0))
        );
        assert_eq!(source_absolute_detection_interval(12.0, 0.0, 300.0), None);
    }

    #[test]
    fn native_identification_temporary_wav_is_removed_after_request_cleanup() {
        let path = std::env::temp_dir().join(format!(
            "burrata-native-identification-test-{}.wav",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&path, b"fixture").unwrap();
        drop(TemporaryPcmFile(path.clone()));
        assert!(!path.exists());
    }

    #[test]
    fn native_queue_uses_shared_unicode_collation_equal_pairs() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/track-sort-conformance.json"
        ))
        .unwrap();
        let collator = burrata_store::track_sort_text::collator().unwrap();
        for pair in fixture["equalPairs"].as_array().unwrap() {
            assert_eq!(
                collator.compare(pair[0].as_str().unwrap(), pair[1].as_str().unwrap()),
                std::cmp::Ordering::Equal
            );
        }
    }

    #[test]
    fn steady_buffer_watch_is_scoped_to_owned_post_start_buffering_state() {
        let started = Instant::now();
        assert_eq!(
            steady_buffering_deadline(started),
            started + burrata_core::playback_policy::BUFFERING_GRACE
        );
        let mut state = State::default();
        state.generation = 42;
        state.seek_serial = 3;
        state.buffering_count = 7;
        state.status = "buffering".into();
        state.first_audio_ms = Some(1_372);
        state.output_ready = true;
        state.steady_http_stream = true;
        state.duration = 181.4;
        state.candidate = Some(Candidate::default());
        let watched = (42, 3, 7);
        assert!(steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));

        state.status = "playing".into(); // A short buffering gap recovered naturally.
        assert!(!steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));
        state.status = "buffering".into();
        assert!(!steady_buffering_watch_matches(
            &state, 43, watched.1, watched.2
        ));
        assert!(!steady_buffering_watch_matches(
            &state,
            watched.0,
            watched.1 + 1,
            watched.2
        ));
        assert!(!steady_buffering_watch_matches(
            &state,
            watched.0,
            watched.1,
            watched.2 + 1
        ));

        state.buffering_count = watched.2;
        state.pending_seek_generation = Some(watched.0);
        assert!(!steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));
        state.pending_seek_generation = None;
        state.output_ready = false;
        assert!(!steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));
        state.output_ready = true;
        state.first_audio_ms = Some(1_372);
        state.steady_http_stream = false; // Local, radio, or unqualified source.
        assert!(!steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));
        state.steady_http_stream = true;
        state.station = Some(
            serde_json::from_value(json!({
                "id": "radio-test",
                "name": "Test station",
                "streamUrl": "https://radio.example/live",
                "sourceUrl": "https://radio.example/"
            }))
            .unwrap(),
        );
        assert!(steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));
        state.station = None;
        state.duration = 0.;
        assert!(steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));
        state.duration = 181.4;
        state.first_audio_ms = None;
        assert!(!steady_buffering_watch_matches(
            &state, watched.0, watched.1, watched.2
        ));
    }

    #[test]
    fn steady_buffer_watch_requires_known_http_stream_and_excludes_radio_local_or_unknown() {
        assert!(steady_http_stream(
            "https://media.example/audio",
            false,
            Some(181.4)
        ));
        assert!(steady_http_stream(
            "http://media.example/audio",
            false,
            Some(181.4)
        ));
        assert!(!steady_http_stream(
            "/library/audio.flac",
            false,
            Some(181.4)
        ));
        assert!(!steady_http_stream(
            "file:///library/audio.flac",
            false,
            Some(181.4)
        ));
        assert!(!steady_http_stream(
            "https://radio.example/live",
            true,
            Some(181.4)
        ));
        assert!(!steady_http_stream(
            "https://media.example/audio",
            false,
            None
        ));
        assert!(!steady_http_stream(
            "https://media.example/audio",
            false,
            Some(0.0)
        ));
        assert!(!steady_http_stream(
            "https://media.example/audio",
            false,
            Some(f64::NAN)
        ));
    }

    #[tokio::test]
    async fn steady_buffer_wait_expires_only_while_owner_is_still_buffering() {
        let (_sender, updates) = watch::channel(json!({"revision": 0}));
        assert!(
            wait_for_steady_buffering_deadline(
                updates,
                Instant::now() - Duration::from_millis(1),
                || true,
            )
            .await
        );

        let (_sender, updates) = watch::channel(json!({"revision": 0}));
        assert!(
            !wait_for_steady_buffering_deadline(
                updates,
                Instant::now() - Duration::from_millis(1),
                || false, // Already resumed or replaced before the deadline task ran.
            )
            .await
        );
    }

    #[tokio::test]
    async fn steady_buffer_wait_exits_on_closed_updates_or_changed_owner_without_sleeping() {
        let (sender, updates) = watch::channel(json!({"revision": 0}));
        drop(sender);
        assert!(
            !wait_for_steady_buffering_deadline(
                updates,
                Instant::now() + Duration::from_secs(60),
                || true,
            )
            .await
        );

        let (sender, updates) = watch::channel(json!({"revision": 0}));
        let current = Arc::new(Mutex::new(true));
        let observed = current.clone();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let first_check = Mutex::new(Some(entered_tx));
        let waiter = tokio::spawn(async move {
            wait_for_steady_buffering_deadline(
                updates,
                Instant::now() + Duration::from_secs(60),
                move || {
                    if let Some(entered) = first_check.lock().unwrap().take() {
                        let _ = entered.send(());
                    }
                    *observed.lock().unwrap()
                },
            )
            .await
        });
        entered_rx.await.unwrap();
        *current.lock().unwrap() = false; // New buffering count, seek, pause, or replacement.
        sender.send_replace(json!({"revision": 1}));
        assert!(!waiter.await.unwrap());
    }

    #[test]
    fn steady_buffer_timeout_respects_existing_bounded_recovery_limit() {
        let mut state = State::default();
        state.candidate = Some(Candidate::default());
        state.first_audio_ms = Some(100);
        assert!(can_retry_failed_stream(
            &state,
            "Audio stalled for 20 seconds after playback started. Check the connection or choose another source."
        ));
        state.recovery = 1;
        assert!(can_retry_failed_stream(
            &state,
            "Audio stalled for 20 seconds after playback started. Check the connection or choose another source."
        ));
        state.recovery = 2;
        assert!(!can_retry_failed_stream(
            &state,
            "Audio stalled for 20 seconds after playback started. Check the connection or choose another source."
        ));
    }

    #[test]
    fn startup_retries_share_the_original_resolution_deadline() {
        let first_request = Instant::now() - Duration::from_secs(18);
        let deadline = startup_deadline(first_request, false);
        let retry_deadline = startup_deadline(first_request, false);
        let fresh_retry_deadline = startup_deadline(first_request, true);

        assert_eq!(deadline, retry_deadline);
        assert!(deadline <= Instant::now() + Duration::from_secs(3));
        assert!(fresh_retry_deadline > deadline + Duration::from_secs(15));
    }

    #[test]
    fn ready_seek_gets_a_fresh_generation_scoped_deadline_but_paused_seek_waits_for_resume() {
        let old_startup = Instant::now() - Duration::from_secs(30);
        assert!(startup_deadline(old_startup, false) < Instant::now());

        let seek_started = Instant::now();
        let deadline = ready_seek_watchdog_deadline("playing", seek_started).unwrap();
        assert!(deadline > Instant::now() + Duration::from_secs(15));
        assert_eq!(ready_seek_watchdog_deadline("paused", seek_started), None);

        assert!(seek_watchdog_waiting_for_audio(42, "buffering", 42, 1, 1));
        assert!(!seek_watchdog_waiting_for_audio(42, "playing", 42, 1, 1));
        assert!(!seek_watchdog_waiting_for_audio(42, "paused", 42, 1, 1));
        // Stop or another playback action advances generation; the old waiter
        // must then exit without expiring or stopping the new session.
        assert!(!seek_watchdog_waiting_for_audio(43, "buffering", 42, 1, 1));
        // A pause/resume can retain the generation but still starts a fresh
        // watchdog epoch, so an old deadline cannot expire the resumed seek.
        assert!(!seek_watchdog_waiting_for_audio(42, "buffering", 42, 2, 1));
    }

    #[tokio::test]
    async fn paused_seek_resume_invalidates_old_watchdog_and_starts_a_fresh_wait() {
        let (sender, updates) = watch::channel(json!({"revision": 0}));
        let current = Arc::new(Mutex::new((42, "buffering".to_owned(), 1)));
        let observed = current.clone();
        let (checked_tx, checked_rx) = tokio::sync::oneshot::channel();
        let first_check = Mutex::new(Some(checked_tx));
        let old_waiter = tokio::spawn(async move {
            wait_for_ready_seek_audio(
                updates,
                42,
                1,
                Instant::now() + Duration::from_secs(5),
                move || {
                    if let Some(tx) = first_check.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    observed.lock().unwrap().clone()
                },
            )
            .await
        });

        checked_rx.await.unwrap();
        *current.lock().unwrap() = (42, "paused".into(), 2);
        sender.send_replace(json!({"revision": 1}));
        *current.lock().unwrap() = (42, "buffering".into(), 3);
        sender.send_replace(json!({"revision": 2}));

        assert!(!old_waiter.await.unwrap());

        let (_fresh_sender, fresh_updates) = watch::channel(json!({"revision": 2}));
        let fresh_state = current.clone();
        assert!(
            wait_for_ready_seek_audio(
                fresh_updates,
                42,
                3,
                Instant::now() + Duration::from_millis(10),
                move || fresh_state.lock().unwrap().clone(),
            )
            .await
        );
    }

    fn automation_start_fixture() -> Value {
        json!({"generation":1,"entryId":"first","seekSerial":0,"status":"resolving",
            "diagnostics":{"operationId":"native-request","recoveryCount":0}})
    }

    #[tokio::test]
    async fn automation_start_follows_owned_source_recovery_until_audio() {
        // Restored paused sessions can legitimately have no prior operation ID.
        for operation_id in [json!("native-request"), Value::Null] {
            let mut original = automation_start_fixture();
            original["diagnostics"]["operationId"] = operation_id;
            let (tx, rx) = watch::channel(original.clone());
            let pending = tokio::spawn(wait_for_automation_start(rx, original.clone()));
            let mut recovery = original;
            recovery["generation"] = json!(2);
            recovery["diagnostics"]["recoveryCount"] = json!(1);
            tx.send_replace(recovery.clone());
            tokio::task::yield_now().await;
            assert!(!pending.is_finished());
            recovery["status"] = json!("playing");
            tx.send_replace(recovery);
            assert!(tokio::time::timeout(Duration::from_secs(1), pending)
                .await
                .unwrap()
                .unwrap()
                .is_ok());
        }
    }

    #[tokio::test]
    async fn automation_start_returns_owned_recovery_failure_instead_of_supersession() {
        let original = automation_start_fixture();
        let (tx, rx) = watch::channel(original.clone());
        let mut failed = original.clone();
        failed["generation"] = json!(2);
        failed["diagnostics"]["recoveryCount"] = json!(1);
        failed["status"] = json!("failed");
        failed["playerMessage"] = json!("Fixture source expired");
        tx.send_replace(failed);
        assert_eq!(
            wait_for_automation_start(rx, original).await.unwrap_err(),
            "Fixture source expired"
        );
    }

    #[tokio::test]
    async fn automation_start_follows_only_skips_owned_by_the_original_queue() {
        let mut original = automation_start_fixture();
        original["queueRevision"] = json!(7);
        let (tx, rx) = watch::channel(original.clone());
        let pending = tokio::spawn(wait_for_automation_start(rx, original.clone()));
        let mut skipped = json!({
            "generation":3,"entryId":"third","seekSerial":0,"queueRevision":7,"status":"resolving",
            "failureSkipOrigin":"native-request",
            "diagnostics":{"operationId":"native-auto-transition","recoveryCount":0}
        });
        tx.send_replace(skipped.clone());
        tokio::task::yield_now().await;
        assert!(!pending.is_finished());
        skipped["status"] = json!("playing");
        tx.send_replace(skipped.clone());
        assert!(tokio::time::timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap()
            .is_ok());

        let mut exhausted = skipped.clone();
        exhausted["status"] = json!("failed");
        exhausted["playerMessage"] = json!("No playable source for the final track");
        let (_tx, rx) = watch::channel(exhausted);
        assert_eq!(
            wait_for_automation_start(rx, original.clone())
                .await
                .unwrap_err(),
            "No playable source for the final track"
        );

        for (field, replacement) in [
            ("failureSkipOrigin", json!("another-request")),
            ("queueRevision", json!(8)),
            ("seekSerial", json!(1)),
        ] {
            let mut changed = skipped.clone();
            changed[field] = replacement;
            assert!(
                !automation_start_still_owned(
                    &original,
                    &changed,
                    changed["failureSkipOrigin"].as_str()
                ),
                "{field}"
            );
        }
    }

    #[tokio::test]
    async fn automation_start_checks_command_and_seek_even_before_the_decoder_changes() {
        let original = automation_start_fixture();
        let mut playing = original.clone();
        playing["status"] = json!("playing");
        playing["entryId"] = json!("queue-edit-retaining-playback");
        let (_tx, rx) = watch::channel(playing.clone());
        assert!(wait_for_automation_start(rx, original.clone())
            .await
            .is_ok());

        for (field, replacement) in [
            ("/diagnostics/operationId", json!("native-transition")),
            ("/seekSerial", json!(1)),
        ] {
            let mut replaced = playing.clone();
            *replaced.pointer_mut(field).unwrap() = replacement;
            let (_tx, rx) = watch::channel(replaced);
            assert_eq!(
                wait_for_automation_start(rx, original.clone())
                    .await
                    .unwrap_err(),
                "Playback request was superseded"
            );
        }
    }

    #[tokio::test]
    async fn automation_start_receipt_rejects_replacement_after_observing_the_owned_skip() {
        let mut original = automation_start_fixture();
        original["queueRevision"] = json!(7);
        let mut successor = State {
            generation: 3,
            queue_revision: 7,
            operation_id: Some("native-auto-transition".into()),
            failure_skip_origin: Some("native-request".into()),
            status: "playing".into(),
            queue: (0..51)
                .map(|index| Track {
                    id: format!("fixture:{index}"),
                    ..Track::default()
                })
                .collect(),
            entries: (0..51).map(|index| format!("original-{index}")).collect(),
            index: 2,
            ..State::default()
        };
        let mut first_audio = successor.snapshot(true, false);
        first_audio["failureSkipOrigin"] = json!("native-request");
        let (_tx, rx) = watch::channel(first_audio);
        let started = wait_for_automation_start(rx, original).await.unwrap();

        let receipt = successor.automation_start_receipt(true, &started).unwrap();
        assert_eq!(receipt, successor.snapshot_page(true, 0, 50));
        assert_eq!(receipt["trackId"], "fixture:2");
        assert_eq!(receipt["entryId"], "original-2");
        assert_eq!(receipt["queueLimit"], 50);
        assert_eq!(receipt["queueHasMore"], true);
        assert!(receipt.get("failureSkipOrigin").is_none());

        // The other command can acquire the command lock before this request
        // reads its receipt, even though this request already observed audio.
        begin_operation(
            &mut successor,
            Some("native-other"),
            "transition",
            Instant::now(),
            None,
            None,
            None,
        );
        assert_eq!(
            successor
                .automation_start_receipt(true, &started)
                .unwrap_err(),
            "Playback request was superseded"
        );
        successor.generation += 1;
        replace_queued_tracks(
            &mut successor,
            vec![Track {
                id: "fixture:replacement".into(),
                ..Track::default()
            }],
            false,
        );
        assert_eq!(
            successor
                .automation_start_receipt(true, &started)
                .unwrap_err(),
            "Playback request was superseded"
        );
    }

    #[test]
    fn automation_start_rejects_new_commands_occurrences_and_seeks() {
        let original = automation_start_fixture();
        let mut recovery = original.clone();
        recovery["generation"] = json!(2);
        recovery["diagnostics"]["recoveryCount"] = json!(1);
        assert!(automation_start_still_owned(&original, &recovery, None));
        for pointer in [
            "/diagnostics/operationId",
            "/entryId",
            "/seekSerial",
            "/diagnostics/recoveryCount",
            "/generation",
        ] {
            let mut replaced = recovery.clone();
            *replaced.pointer_mut(pointer).unwrap() = match pointer {
                "/diagnostics/operationId" | "/entryId" => json!("another-request"),
                "/seekSerial" => json!(1),
                _ => json!(0),
            };
            assert!(
                !automation_start_still_owned(&original, &replaced, None),
                "{pointer}"
            );
        }
    }

    #[test]
    fn native_operation_ids_cover_startup_seek_and_transitions_without_reusing_ids() {
        let startup = ensure_command_operation_id(None, "play").unwrap();
        let seek = ensure_command_operation_id(None, "seek").unwrap();
        let mut state = State::default();
        begin_operation(
            &mut state,
            None,
            "transition",
            Instant::now(),
            None,
            None,
            None,
        );
        let transition = state.operation_id.clone().unwrap();

        assert!(startup.starts_with("native-"));
        assert!(seek.starts_with("native-"));
        assert!(transition.starts_with("native-"));
        assert_ne!(startup, seek);
        assert_ne!(startup, transition);
        assert_ne!(seek, transition);
        let trace = burrata_providers::playback_sources::SourceTrace::new(
            Some(startup.clone()),
            Some(seek.clone()),
            None,
        )
        .payload("resolution_start", "youtube", json!({}));
        assert_eq!(trace["nativeOperationId"], startup);
        assert_eq!(trace["nativeSeekOperationId"], seek);
    }

    #[test]
    fn explicit_operation_ids_are_preserved_for_commands_and_transitions() {
        let explicit = "client:op.42".to_owned();
        assert_eq!(
            ensure_command_operation_id(Some(explicit.clone()), "seek"),
            Some(explicit.clone())
        );
        let mut state = State::default();
        begin_operation(
            &mut state,
            Some(&explicit),
            "startup",
            Instant::now(),
            None,
            None,
            None,
        );
        assert_eq!(state.operation_id.as_deref(), Some(explicit.as_str()));
        assert_eq!(
            parse_operation_id(Some(&json!(explicit))).unwrap(),
            Some(explicit.clone())
        );
        let payload = burrata_providers::playback_sources::SourceTrace::new(
            Some(explicit.clone()),
            None,
            None,
        )
        .payload("resolution_start", "youtube", json!({}));
        assert_eq!(payload["nativeOperationId"], explicit);
    }

    #[test]
    fn seek_ownership_follows_the_current_occurrence_through_generation_changes() {
        let track = Track {
            id: "repeated-track".into(),
            ..Track::default()
        };
        let mut state = State {
            queue: vec![track.clone(), track],
            entries: vec!["first-occurrence".into(), "second-occurrence".into()],
            index: 1,
            generation: 27,
            ..State::default()
        };
        assert!(!seek_entry_is_current(&state, Some("first-occurrence")));
        assert!(seek_entry_is_current(&state, Some("second-occurrence")));
        state.generation += 1;
        assert!(seek_entry_is_current(&state, Some("second-occurrence")));
        assert!(seek_entry_is_current(&state, None));
    }

    #[test]
    fn stopped_and_finished_seek_stays_paused_and_resumes_chosen_position() {
        for status in ["idle", "ended"] {
            for output_ready in [false, true] {
                let mut state = State::default();
                state.queue = vec![Track {
                    id: "track".into(),
                    duration_seconds: Some(120.),
                    ..Default::default()
                }];
                state.entries = vec!["occurrence".into()];
                state.status = status.into();
                state.output_ready = output_ready;
                state.duration = 120.;
                state.position = 120.;
                state.natural_queue_end = true;
                assert_eq!(state.snapshot(true, true)["canSeek"], json!(true));
                assert!(deferred_seek_status(status, output_ready));
                // execute cancels the old output before this state helper.
                state.output_ready = false;
                state.generation = 2;
                defer_paused_seek(&mut state);
                state.position = 37.;
                assert_eq!(state.status, "paused");
                assert!(!state.natural_queue_end);
                assert_eq!(state.resume_target(), (37., false, true));
                assert_eq!(state.entries[0], "occurrence");
                assert!(state.seek_first_audio_ms.is_none());
            }
        }
        assert!(!deferred_seek_status("failed", false));
        assert!(!deferred_seek_status("playing", false));
        assert!(!deferred_seek_status("paused", true));
    }

    #[test]
    fn paused_not_ready_seek_retains_context_until_restarted_audio_is_consumed() {
        for interrupted_status in ["buffering", "resolving"] {
            let mut state = State::default();
            state.status = interrupted_status.into();
            state.generation_counter = 6;
            state.generation = 6;
            state.request_started = Instant::now() - Duration::from_secs(60);
            // Pause cancels unready output. A subsequent deferred seek cancels
            // again to invalidate callbacks, but cannot start output while paused.
            state.status = "paused".into();
            state.output_ready = false;
            state.generation_counter += 1;
            state.generation = state.generation_counter;
            let received = Instant::now() - Duration::from_secs(10);
            record_seek_context(
                &mut state,
                Some("native-deferred-seek".into()),
                received,
                Some(1000),
                Some(12),
                Some(88),
            );
            defer_paused_seek(&mut state);
            assert_eq!(state.status, "paused");
            assert!(!state.output_ready);
            assert_eq!(state.pending_seek_generation, Some(7));
            assert!(state.seek_requested.is_none());
            assert!(state.seek_first_audio_ms.is_none());

            let resumed = Instant::now();
            arm_resumed_seek_metrics(&mut state, resumed);
            // A restored paused queue may have no session. Its startup metric
            // reset must not erase this freshly armed seek request.
            assert!(state.session.is_empty());
            reset_seek_metrics_for_start(&mut state, true);
            assert_eq!(state.seek_requested, Some(resumed));
            assert_eq!(restart_deadline(&state), operation_deadline(resumed));
            assert!(restart_deadline(&state) > startup_deadline(state.request_started, false));
            note_audio_started(&mut state);
            assert!(state.seek_first_audio_ms.is_some());
            assert!(state.seek_operation_first_audio_ms.is_some());
            assert_eq!(state.seek_operation_received_at, Some(received));
            assert_eq!(
                state.seek_operation_id.as_deref(),
                Some("native-deferred-seek")
            );
            assert_eq!(state.seek_client_started_at_ms, Some(1000));
            assert_eq!(state.seek_click_to_ipc_ms, Some(12));
            assert_eq!(state.seek_command_bytes, Some(88));
        }
    }

    #[test]
    fn native_decoder_diagnostic_events_share_generation_and_operation_without_media_metadata() {
        assert!(burrata_providers::playback_diagnostics::phase_is_allowed(
            "decoder_start"
        ));
        assert!(burrata_providers::playback_diagnostics::phase_is_allowed(
            "decoder_end"
        ));
        let context = NativeDecoderDiagnosticContext {
            resolution_id: uuid::Uuid::new_v4().to_string(),
            native_operation_id: Some("native-operation-123".into()),
            provider: "youtube".into(),
            generation: 27,
            request_started: Instant::now() - Duration::from_millis(40),
            decoder_started: Instant::now() - Duration::from_millis(12),
        };
        let start = native_decoder_diagnostic_payload(&context, "decoder_start", None, None);
        let end = native_decoder_diagnostic_payload(
            &context,
            "decoder_end",
            Some("success"),
            Some("decoder"),
        );
        assert_eq!(start["resolutionId"], context.resolution_id);
        assert_eq!(end["resolutionId"], context.resolution_id);
        assert_eq!(start["nativeOperationId"], "native-operation-123");
        assert_eq!(end["nativeOperationId"], start["nativeOperationId"]);
        assert_eq!(start["details"]["generation"], 27);
        assert_eq!(end["details"]["generation"], 27);
        assert_eq!(start["phase"], "decoder_start");
        assert_eq!(end["phase"], "decoder_end");
        assert_eq!(end["details"]["outcome"], "success");
        assert_eq!(end["details"]["category"], "decoder");
        let encoded = serde_json::to_string(&json!([start, end])).unwrap();
        assert!(!encoded.contains("title"));
        assert!(!encoded.contains("url"));
        assert!(!encoded.contains("error"));
    }

    #[test]
    fn new_start_clears_old_seek_timer_but_resume_without_seek_does_not_fabricate_one() {
        let mut state = State::default();
        state.session = "existing-prior-track-session".into();
        state.seek_requested = Some(Instant::now() - Duration::from_secs(60));
        state.seek_first_audio_ms = Some(3);
        reset_seek_metrics_for_start(&mut state, false);
        assert!(state.seek_requested.is_none());
        assert!(state.seek_first_audio_ms.is_none());
        assert_eq!(
            restart_deadline(&state),
            startup_deadline(state.request_started, false)
        );
        reset_seek_metrics_for_start(&mut state, true);
        assert!(state.seek_requested.is_none());
    }

    #[test]
    fn paused_seek_records_metrics_only_after_resume_and_consumption() {
        let mut state = State::default();
        state.generation = 42;
        state.pending_seek_generation = Some(42);
        state.seek_operation_id = Some("native-paused-seek".into());
        let received_at = Instant::now() - Duration::from_secs(10);
        state.seek_operation_received_at = Some(received_at);
        assert!(state.seek_requested.is_none());
        assert!(state.seek_first_audio_ms.is_none());
        assert!(state.seek_operation_first_audio_ms.is_none());

        let resumed_at = Instant::now();
        arm_resumed_seek_metrics(&mut state, resumed_at);
        assert_eq!(state.seek_requested, Some(resumed_at));
        // Resume itself is not mixer consumption and cannot publish audio metrics.
        assert!(state.seek_first_audio_ms.is_none());
        assert!(state.seek_operation_first_audio_ms.is_none());
        arm_resumed_seek_metrics(&mut state, Instant::now());
        assert_eq!(state.seek_requested, Some(resumed_at));
        note_audio_started(&mut state);
        assert!(state.seek_requested.is_none());
        assert!(state.seek_first_audio_ms.is_some());
        assert!(state.seek_operation_first_audio_ms.unwrap() >= 10_000);
        assert_eq!(state.seek_operation_received_at, Some(received_at));
        assert_eq!(
            state.seek_operation_id.as_deref(),
            Some("native-paused-seek")
        );
    }

    #[test]
    fn ordinary_resume_and_stale_pending_seek_do_not_arm_seek_metrics() {
        let mut state = State::default();
        state.generation = 42;
        arm_resumed_seek_metrics(&mut state, Instant::now());
        assert!(state.seek_requested.is_none());
        state.pending_seek_generation = Some(41);
        arm_resumed_seek_metrics(&mut state, Instant::now());
        assert!(state.seek_requested.is_none());
    }

    #[test]
    fn seek_operation_latency_includes_receipt_wait_without_changing_decoder_latency() {
        let now = Instant::now();
        let mut state = State::default();
        state.seek_operation_received_at = Some(now - std::time::Duration::from_millis(50));
        state.seek_requested = Some(now - std::time::Duration::from_millis(10));
        note_audio_started(&mut state);
        let decoder = state.seek_first_audio_ms.unwrap();
        let complete = state.seek_operation_first_audio_ms.unwrap();
        assert!(decoder >= 10);
        assert!(complete >= decoder + 39);
    }

    #[test]
    fn reopening_a_stream_preserves_completed_startup_timings() {
        let started = Instant::now();
        let mut state = State {
            request_started: started,
            ..State::default()
        };
        begin_operation(&mut state, None, "startup", started, None, None, None);
        note_startup_source_ready(&mut state, started + Duration::from_millis(150));
        state.first_audio_ms = Some(200);
        state.operation_first_audio_ms = Some(200);

        let reopened = started + Duration::from_secs(45);
        note_startup_source_ready(&mut state, reopened);
        assert_eq!(state.source_ready_ms, Some(150));
        assert_eq!(state.operation_source_ready_ms, Some(150));

        begin_operation(&mut state, None, "recovery", reopened, None, None, None);
        note_startup_source_ready(&mut state, reopened + Duration::from_millis(75));
        assert_eq!(state.source_ready_ms, Some(150));
        assert_eq!(state.operation_source_ready_ms, Some(75));
    }

    #[test]
    fn operation_ids_are_bounded_and_snapshot_traces_startup_and_seek_phases() {
        assert_eq!(
            parse_operation_id(Some(&json!("op-123"))).unwrap(),
            Some("op-123".into())
        );
        assert!(parse_operation_id(Some(&json!("bad id"))).is_err());
        assert!(parse_operation_id(Some(&json!("x".repeat(81)))).is_err());
        assert_eq!(
            parse_client_started_at_ms(Some(&json!(123.5))).unwrap(),
            Some(124)
        );
        assert!(parse_client_started_at_ms(Some(&json!("123"))).is_err());

        let mut state = State::default();
        begin_operation(
            &mut state,
            Some("op-123"),
            "startup",
            Instant::now(),
            Some(100),
            Some(25),
            Some(256),
        );
        state.operation_source_ready_ms = Some(40);
        state.operation_first_audio_ms = Some(95);
        state.seek_operation_id = Some("seek-456".into());
        state.seek_operation_received_at = Some(Instant::now());
        state.seek_first_audio_ms = Some(12);
        state.seek_command_bytes = Some(64);
        state.seek_operation_first_audio_ms = Some(16);
        let snapshot = state.snapshot(true, false);

        assert_eq!(snapshot["diagnostics"]["operationId"], "op-123");
        assert_eq!(snapshot["diagnostics"]["operationKind"], "startup");
        assert_eq!(snapshot["diagnostics"]["clientStartedAtMs"], 100);
        assert_eq!(snapshot["diagnostics"]["clickToIpcMs"], 25);
        assert_eq!(snapshot["diagnostics"]["commandSerializedBytes"], 256);
        assert_eq!(
            snapshot["diagnostics"]["operationTrace"][0]["phase"],
            "ipc_received"
        );
        assert_eq!(snapshot["diagnostics"]["operationTrace"][1]["atMs"], 40);
        assert_eq!(snapshot["diagnostics"]["operationTrace"][2]["atMs"], 95);
        assert_eq!(snapshot["diagnostics"]["seekOperationId"], "seek-456");
        assert_eq!(snapshot["diagnostics"]["seekCommandSerializedBytes"], 64);
        assert_eq!(snapshot["diagnostics"]["seekTrace"][1]["atMs"], 16);
        assert_eq!(snapshot["diagnostics"]["seekFirstAudioMs"], 12);
        assert_eq!(snapshot["diagnostics"]["seekOperationFirstAudioMs"], 16);
    }

    #[test]
    fn bulk_removal_preserves_occurrence_and_rejects_stale_or_invalid_sets_atomically() {
        let mut state = State::default();
        state.queue = vec![Track::default(); 5];
        state.entries = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        state.index = 2;
        remove_queue_occurrences(&mut state, &[4, 0, 4, 3], Some(0)).unwrap();
        assert_eq!(state.entries, ["b", "c"]);
        assert_eq!(state.index, 1);
        assert_eq!(state.queue_revision, 1);
        let before = state.snapshot(true, true);
        assert!(remove_queue_occurrences(&mut state, &[0], Some(0)).is_err());
        assert!(remove_queue_occurrences(&mut state, &[0, 1], Some(1)).is_err());
        assert!(remove_queue_occurrences(&mut state, &[0, 99], Some(1)).is_err());
        assert_eq!(state.snapshot(true, true), before);
        remove_queue_occurrences(&mut state, &[0], Some(1)).unwrap();
        assert_eq!(state.entries, ["c"]);
        assert_eq!(state.index, 0);
    }

    #[test]
    fn guarded_reorders_reject_competing_revision_before_any_mutation() {
        let mut state = State::default();
        state.queue = vec![Track::default(); 3];
        state.entries = vec!["a".into(), "b".into(), "c".into()];
        state.index = 1;
        let shared = std::sync::Arc::new(std::sync::Mutex::new(state));
        let gate = std::sync::Arc::new(std::sync::Barrier::new(3));
        let handles: Vec<_> = (0..2)
            .map(|competitor| {
                let shared = shared.clone();
                let gate = gate.clone();
                std::thread::spawn(move || {
                    gate.wait();
                    reorder_queue_state(
                        &mut shared.lock().unwrap(),
                        if competitor == 0 { 2 } else { 0 },
                        if competitor == 0 { 0 } else { 2 },
                        Some(0),
                    )
                })
            })
            .collect();
        gate.wait();
        assert_eq!(
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(Result::is_ok)
                .count(),
            1
        );
        let mut state = shared.lock().unwrap();
        assert!(state.entries == ["c", "a", "b"] || state.entries == ["b", "c", "a"]);
        let before = state.snapshot(true, true);
        assert!(reorder_queue_state(&mut state, 0, 2, Some(0)).is_err());
        assert_eq!(state.snapshot(true, true), before);
        let revision = state.queue_revision;
        let (from, to) = if state.entries[0] == "c" {
            (0, 2)
        } else {
            (2, 0)
        };
        reorder_queue_state(&mut state, from, to, Some(revision)).unwrap();
        assert_eq!(state.entries, ["a", "b", "c"]);
        assert_eq!(state.index, 1);
        assert_eq!(state.queue_revision, 2);
        reorder_queue_state(&mut state, 0, 1, None).unwrap();
        assert_eq!(state.queue_revision, 3);
    }

    #[test]
    fn queue_selection_uses_occurrence_identity_for_duplicate_track_ids() {
        let duplicate = Track {
            id: "same-track".into(),
            ..Track::default()
        };
        let mut state = State::default();
        state.queue = vec![duplicate.clone(), duplicate];
        state.entries = vec!["occurrence-a".into(), "occurrence-b".into()];
        state.queue_revision = 7;
        state.index = 0;

        select_queue_occurrence(&mut state, 1, Some(7), Some("occurrence-b"), |state| {
            state.index = 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(state.queue[0].id, state.queue[1].id);
        assert_eq!(state.entries[state.index], "occurrence-b");

        // Older callers that omit both guards retain legacy index semantics.
        select_queue_occurrence(&mut state, 0, None, None, |state| {
            state.index = 0;
            Ok(())
        })
        .unwrap();
        assert_eq!(state.entries[state.index], "occurrence-a");
    }

    #[test]
    fn youtube_source_retry_preserves_the_paged_queue_and_duplicate_occurrences() {
        let track = Track {
            id: "youtube:fakeVideo01".into(),
            provider: "youtube".into(),
            provider_id: "fakeVideo01".into(),
            source_url: "https://www.youtube.com/watch?v=fakeVideo01".into(),
            provenance: json!({"catalogProvider": "youtube-music", "userSelectedSource": true}),
            ..Default::default()
        };
        let mut state = State::default();
        state.queue = vec![track; 500];
        state.entries = (0..500).map(|i| format!("occurrence-{i}")).collect();
        state.queue_revision = 7;
        state.index = 321;
        state.status = "failed".into();
        state.queue_context_name = Some("Fixture queue".into());
        for entry in ["occurrence-320", "occurrence-321"] {
            state.view_manifests.insert(entry.into(), "manifest".into());
        }
        state.hydrated_view_entries.insert("occurrence-321".into());
        state.user_queued_entries.insert("occurrence-321".into());
        let entries = state.entries.clone();

        assert!(select_queue_occurrence(
            &mut state,
            321,
            Some(7),
            Some("occurrence-320"),
            |state| unpin_failed_youtube_occurrence(state, 321),
        )
        .is_err());
        assert_eq!(state.queue_revision, 7);
        assert_eq!(state.queue[321].provenance["userSelectedSource"], true);

        select_queue_occurrence(&mut state, 321, Some(7), Some("occurrence-321"), |state| {
            unpin_failed_youtube_occurrence(state, 321)
        })
        .unwrap();

        assert_eq!(state.entries, entries);
        assert_eq!(state.index, 321);
        assert_eq!(state.queue.len(), 500);
        assert_eq!(state.queue_revision, 8);
        assert_eq!(state.queue_context_name.as_deref(), Some("Fixture queue"));
        assert!(state.user_queued_entries.contains("occurrence-321"));
        assert!(state.view_manifests.contains_key("occurrence-320"));
        assert!(!state.view_manifests.contains_key("occurrence-321"));
        assert_eq!(state.queue[320].provenance["userSelectedSource"], true);
        assert!(state.queue[321]
            .provenance
            .get("userSelectedSource")
            .is_none());
        assert_eq!(
            state.queue[321].provenance["catalogProvider"],
            "youtube-music"
        );
    }

    #[test]
    fn stale_queue_selection_reorder_or_removal_does_not_mutate_playback() {
        let duplicate = Track {
            id: "same-track".into(),
            ..Track::default()
        };
        let mut state = State::default();
        state.queue = vec![duplicate.clone(), duplicate.clone(), duplicate];
        state.entries = vec![
            "occurrence-a".into(),
            "occurrence-b".into(),
            "occurrence-c".into(),
        ];
        state.queue_revision = 4;
        state.index = 0;
        state.generation = 22;
        state.position = 13.0;
        state.status = "playing".into();

        // A reorder puts C at the displayed B index and advances the revision.
        state.queue.swap(1, 2);
        state.entries.swap(1, 2);
        state.queue_revision = 5;
        let before_reorder_rejection = state.snapshot(true, true);
        let mut mutation_ran = false;
        assert!(
            select_queue_occurrence(&mut state, 1, Some(4), Some("occurrence-b"), |state| {
                mutation_ran = true;
                state.index = 1;
                Ok(())
            },)
            .is_err()
        );
        assert!(!mutation_ran);
        assert_eq!(state.snapshot(true, true), before_reorder_rejection);

        // Even at a current revision, an index that now names another occurrence
        // must not run the cancellation/mutation closure.
        assert!(
            select_queue_occurrence(&mut state, 1, Some(5), Some("occurrence-b"), |state| {
                mutation_ran = true;
                state.index = 1;
                Ok(())
            },)
            .is_err()
        );
        assert!(!mutation_ran);
        assert_eq!(state.snapshot(true, true), before_reorder_rejection);

        // A removal also invalidates the older occurrence address before any
        // playback cancellation can occur.
        state.queue.remove(2);
        state.entries.remove(2);
        state.queue_revision = 6;
        let before_removal_rejection = state.snapshot(true, true);
        assert!(
            select_queue_occurrence(&mut state, 1, Some(5), Some("occurrence-b"), |state| {
                mutation_ran = true;
                state.index = 1;
                Ok(())
            },)
            .is_err()
        );
        assert!(!mutation_ran);
        assert_eq!(state.snapshot(true, true), before_removal_rejection);
    }

    #[test]
    fn rr6_display_identity_and_snapshot_only() {
        use burrata_providers::youtube_display_resolver as resolver;
        let mut state = State::default();
        let row = Track {
            id: "youtube:abc".into(),
            provider: "youtube".into(),
            provider_id: "abc".into(),
            title: "Band - Song".into(),
            ..Default::default()
        };
        let other = Track {
            duration_seconds: Some(44.),
            ..row.clone()
        };
        state.queue = vec![row.clone(), other.clone()];
        state.entries = vec!["a".into(), "b".into()];
        let target = resolver::target_of(&row);
        let resolution = resolver::Resolution {
            artist: "Band".into(),
            title: "Song".into(),
            basis: "channel",
            album: None,
            artwork_url: None,
        };
        assert!(state.overlay(&target, &resolution));
        let snapshot = state.snapshot_page(true, 0, 2);
        assert_eq!(snapshot["track"]["artist"], "Band");
        assert_eq!(snapshot["queue"][0]["artist"], "Band");
        assert_eq!(snapshot["queue"][1]["artist"], "");
        assert_eq!(state.queue, [row, other.clone()]);
        state.queue[0] = other;
        assert!(!state.overlay(&target, &resolution));
        assert_eq!(state.snapshot(true, true)["track"]["artist"], "");
    }

    #[test]
    fn queue_snapshot_pages_are_bounded_and_revision_tracks_queue_mutations() {
        let mut state = State::default();
        state.queue = (0..500)
            .map(|index| Track {
                id: format!("track-{index}"),
                title: format!("Track {index}"),
                ..Track::default()
            })
            .collect();
        state.entries = (0..500).map(|index| format!("entry-{index}")).collect();
        let first = state.snapshot_page(true, 0, 500);
        assert_eq!(
            first["queue"].as_array().unwrap().len(),
            MAX_PLAYBACK_QUEUE_PAGE
        );
        assert_eq!(
            first["queueEntryIds"].as_array().unwrap().len(),
            MAX_PLAYBACK_QUEUE_PAGE
        );
        assert_eq!(first["queueTotal"], 500);
        assert_eq!(first["queueOffset"], 0);
        assert_eq!(first["queueLimit"], MAX_PLAYBACK_QUEUE_PAGE);
        assert_eq!(first["queueHasMore"], true);
        assert_eq!(first["queue"][0]["id"], "track-0");
        assert_eq!(first["queueRevision"], 0);

        let next = state.snapshot_page(true, 200, 50);
        assert_eq!(next["queue"].as_array().unwrap().len(), 50);
        assert_eq!(next["queue"][0]["id"], "track-200");
        assert_eq!(next["queueEntryIds"][0], "entry-200");
        assert_eq!(next["queueHasMore"], true);

        let session_before = persisted_session_key(&state);
        mark_queue_changed(&mut state);
        assert_eq!(state.snapshot(true, false)["queueRevision"], 1);
        let watch = state.snapshot(true, false);
        assert_eq!(watch["queueTotal"], 500);
        assert!(
            watch.get("queue").is_none(),
            "queue count metadata must not materialize the queue"
        );
        assert_ne!(persisted_session_key(&state), session_before);
        let last = state.snapshot_page(true, 499, 50);
        assert_eq!(last["queue"].as_array().unwrap().len(), 1);
        assert_eq!(last["queue"][0]["id"], "track-499");
        assert_eq!(last["queueHasMore"], false);
    }

    #[test]
    fn backup_checkpoint_values_capture_full_queue_and_occurrence_contexts() {
        let mut state = State::default();
        state.queue = (0..501)
            .map(|index| Track {
                id: format!("track-{index}"),
                title: format!("Track {index}"),
                ..Track::default()
            })
            .collect();
        state.entries = (0..501).map(|index| format!("entry-{index}")).collect();
        state.index = 320;
        state.position = 12.75;
        state.queue_revision = 9;
        let album = crate::loudness::LoudnessResourceIdentity::album(
            vec![crate::loudness::LoudnessAssetIdentity {
                asset_id: "asset-320".into(),
                file_hash: "a".repeat(64),
                range: crate::loudness::AudioRange::WHOLE_FILE,
            }],
            vec![],
        );
        state
            .loudness_queue_contexts
            .insert("entry-320".into(), album.clone());

        // The routine status snapshot deliberately omits queue materialization;
        // the backup seam has to preserve every queue occurrence itself.
        assert!(state.snapshot(true, false).get("queue").is_none());
        let (queue, session) = state.backup_checkpoint_values();
        assert_eq!(queue["tracks"].as_array().unwrap().len(), 501);
        assert_eq!(queue["entryIds"].as_array().unwrap().len(), 501);
        assert_eq!(queue["entryIds"][500], "entry-500");
        assert_eq!(
            queue["queueLoudnessContexts"]["entry-320"]["scope"],
            "album"
        );
        assert_eq!(session["index"], 320);
        assert_eq!(session["currentEntryId"], "entry-320");
        assert_eq!(session["position"], 12.75);
        assert_eq!(session["queueRevision"], 9);
        assert_eq!(
            serde_json::from_value::<HashMap<String, crate::loudness::LoudnessResourceIdentity>>(
                queue["queueLoudnessContexts"].clone()
            )
            .unwrap()
            .get("entry-320"),
            Some(&album)
        );
    }

    fn chapter_track() -> Track {
        Track {
            id: "chapter:spotify:parent:chapter-1".into(),
            provider: "chapter".into(),
            provider_id: "spotify:parent:chapter-1".into(),
            title: "Excerpt".into(),
            duration_seconds: Some(30.),
            playback_range: Some(burrata_core::models::PlaybackRange {
                parent_track_id: "spotify:parent".into(),
                chapter_id: "chapter-1".into(),
                source_url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
                start_time: 120.,
                end_time: 150.,
                parent_title: "Parent recording".into(),
                parent_duration_seconds: Some(240.),
            }),
            ..Track::default()
        }
    }

    fn chapter_asset(track: &Track, processing: &str) -> burrata_core::models::LocalAsset {
        burrata_core::models::LocalAsset {
            id: "asset-1".into(),
            recording_id: track.id.clone(),
            path: "/music/chapter.flac".into(),
            hash: "hash".into(),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(30.),
            size_bytes: None,
            bitrate_origin: None,
            processing: processing.into(),
            track: track.clone(),
        }
    }

    #[test]
    fn queue_end_repeat_and_previous() {
        assert_eq!(queue_next(2, 1, "off", 1, true), None);
        assert_eq!(queue_next(2, 1, "all", 1, true), Some(0));
        assert_eq!(queue_next(2, 0, "one", 1, true), Some(0));
        assert_eq!(queue_next(2, 0, "one", 1, false), Some(1));
        assert_eq!(queue_next(2, 0, "off", -1, false), Some(0));
    }

    #[test]
    fn natural_queue_end_marker_only_enables_autoplay_after_repeat_off_exhaustion() {
        // The App uses this snapshot marker as its authorization to request
        // automatic queue radio; routine track ends must never set it.
        assert!(is_natural_queue_end(1, 0, "off", true));
        assert!(!is_natural_queue_end(2, 0, "off", true));
        assert!(!is_natural_queue_end(1, 0, "all", true));
        assert!(!is_natural_queue_end(1, 0, "one", true));
        assert!(!is_natural_queue_end(1, 0, "off", false));
        assert!(!is_natural_queue_end(0, 0, "off", true));
    }

    #[test]
    fn sorting_upcoming_preserves_played_prefix_current_and_duplicate_occurrences() {
        let mut state = State::default();
        state.queue = vec![
            Track {
                id: "played".into(),
                ..Track::default()
            },
            Track {
                id: "current".into(),
                ..Track::default()
            },
            Track {
                id: "long".into(),
                title: "Long".into(),
                duration_seconds: Some(200.),
                ..Track::default()
            },
            Track {
                id: "same".into(),
                title: "Same".into(),
                duration_seconds: Some(90.),
                ..Track::default()
            },
            Track {
                id: "same".into(),
                title: "Same".into(),
                duration_seconds: None,
                ..Track::default()
            },
        ];
        state.entries = ["p", "c", "a", "b", "d"].map(str::to_owned).to_vec();
        state.index = 1;

        let collator = burrata_store::track_sort_text::collator().unwrap();
        sort_upcoming(&mut state, "duration", false, collator);

        assert_eq!(state.queue[0].id, "played");
        assert_eq!(state.queue[1].id, "current");
        assert_eq!(state.entries, ["p", "c", "b", "a", "d"]);
        assert_eq!(state.queue[2].duration_seconds, Some(90.));
        assert_eq!(state.queue[4].duration_seconds, None);
    }

    #[test]
    fn native_sort_matches_shared_zero_unknown_rules_and_keeps_reported_count_zero() {
        let collator = burrata_store::track_sort_text::collator().unwrap();
        let zero_duration = Track {
            duration_seconds: Some(0.),
            ..Track::default()
        };
        let positive_duration = Track {
            duration_seconds: Some(10.),
            ..Track::default()
        };
        let zero_bpm = Track {
            bpm: Some(0.),
            ..Track::default()
        };
        let positive_bpm = Track {
            bpm: Some(100.),
            ..Track::default()
        };
        let zero_count = Track {
            provenance: json!({"plays": 0}),
            ..Track::default()
        };
        let unknown_count = Track::default();

        for descending in [false, true] {
            assert_eq!(
                compare_track_sort_values(
                    &zero_duration,
                    &positive_duration,
                    "duration",
                    descending,
                    collator
                ),
                std::cmp::Ordering::Greater,
                "zero duration is unknown and stays last",
            );
            assert_eq!(
                compare_track_sort_values(&zero_bpm, &positive_bpm, "bpm", descending, collator),
                std::cmp::Ordering::Greater,
                "zero BPM is unknown and stays last",
            );
            assert_eq!(
                compare_track_sort_values(
                    &zero_count,
                    &unknown_count,
                    "plays",
                    descending,
                    collator
                ),
                std::cmp::Ordering::Less,
                "reported count zero remains known in both directions",
            );
        }
    }

    #[test]
    fn native_sort_values_match_shared_duration_key_and_nested_count_rules() {
        let major_c = camelot_sort_value("C Major").unwrap();
        let camelot_8b = camelot_sort_value("8B").unwrap();
        let minor_a = camelot_sort_value("A minor").unwrap();
        let camelot_8a = camelot_sort_value("8A").unwrap();
        assert!(
            matches!((major_c, camelot_8b), (TrackSortValue::Number(a), TrackSortValue::Number(b)) if a == b)
        );
        assert!(
            matches!((minor_a, camelot_8a), (TrackSortValue::Number(a), TrackSortValue::Number(b)) if a == b)
        );
        assert!(
            matches!(camelot_sort_value("A"), Some(TrackSortValue::Number(value)) if value == 18.)
        );
        let collator = burrata_store::track_sort_text::collator().unwrap();
        assert_eq!(
            collator.compare("Track 2", "Track 10"),
            std::cmp::Ordering::Less
        );

        let short = Track {
            duration_seconds: Some(91.9),
            provenance: json!({ "remoteCatalog": { "play_count": "1.2k plays" } }),
            ..Track::default()
        };
        let long = Track {
            duration_seconds: Some(92.1),
            provenance: json!({ "remoteCatalog": { "play_count": "2,000" } }),
            ..Track::default()
        };
        assert_eq!(
            compare_track_sort_values(&short, &long, "duration", false, collator),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_track_sort_values(&short, &long, "plays", false, collator),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn skipped_source_failure_diagnostic_survives_next_audio_without_marking_it_failed() {
        let mut state = State::default();
        state.queue = vec![
            Track {
                id: "sasa".into(),
                provider: "spotify".into(),
                provider_id: "track-234".into(),
                title: "Sasa".into(),
                artist: "Timmy Regisford".into(),
                version: Some("Main Version (4:41)".into()),
                duration_seconds: Some(281.),
                source_url: "https://private.example/source".into(),
                ..Track::default()
            },
            Track {
                id: "next".into(),
                ..Track::default()
            },
        ];
        state.index = 1;
        state.last_skipped_track_failure = Some(source_failure_snapshot(
            &state.queue[0],
            "No playable audio match was found for Sasa — Timmy Regisford. Try https://private.example/audio",
        ));

        let snapshot = state.snapshot(true, false);
        assert_eq!(
            snapshot["diagnostics"]["lastSkippedTrackFailure"]["trackId"],
            "sasa"
        );
        assert_eq!(
            snapshot["diagnostics"]["lastSkippedTrackFailure"]["version"],
            "Main Version (4:41)"
        );
        assert_eq!(
            snapshot["diagnostics"]["lastSkippedTrackFailure"]["providerId"],
            "track-234"
        );
        assert!(snapshot["diagnostics"]["lastSkippedTrackFailure"]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.contains("private.example")));

        note_audio_started(&mut state);
        assert!(state.last_source_failure.is_none());
        assert!(state.last_skipped_track_failure.is_some());
        assert_eq!(snapshot["trackId"], "next");
        assert!(snapshot["diagnostics"]["lastSourceFailure"].is_null());
    }

    #[test]
    fn a_part_of_an_album_video_sets_the_length_and_leaves_with_the_next_source() {
        let mut state = State {
            queue: vec![Track::default()],
            ..State::default()
        };
        let part = burrata_core::models::PlaybackRange {
            parent_track_id: "youtube:whole".into(),
            chapter_id: "album-section:whole".into(),
            source_url: "https://www.youtube.com/watch?v=whole".into(),
            start_time: 200.0,
            end_time: 450.0,
            parent_title: "Whole album".into(),
            parent_duration_seconds: None,
        };
        set_section(&mut state, &Some(part));
        assert!(state.duration == 250.0 && state.duration_verified);
        let mut queued = state.queue[0].clone();
        assert!(burrata_providers::album_fallback::take_section(&mut queued).is_some());
        set_section(&mut state, &None);
        assert!(state.queue[0].playback_range.is_none() && !state.duration_verified);
    }

    #[test]
    fn starting_a_new_queue_clears_current_and_skipped_failure_diagnostics() {
        let mut state = State::default();
        let failure = source_failure_snapshot(&Track::default(), "No playable audio source");
        state.last_source_failure = Some(failure.clone());
        state.last_skipped_track_failure = Some(failure);

        clear_playback_failures(&mut state);

        let snapshot = state.snapshot(true, false);
        assert!(snapshot["diagnostics"]["lastSourceFailure"].is_null());
        assert!(snapshot["diagnostics"]["lastSkippedTrackFailure"].is_null());
    }

    #[test]
    fn manual_track_changes_clear_current_error_but_keep_queue_skip_context() {
        let mut state = State::default();
        state.last_source_failure = Some(source_failure_snapshot(
            &Track::default(),
            "Current track failed",
        ));
        state.last_skipped_track_failure = Some(source_failure_snapshot(
            &Track {
                id: "spotify:skipped".into(),
                provider: "spotify".into(),
                provider_id: "skipped".into(),
                ..Track::default()
            },
            "Earlier queue item had no playable source",
        ));

        clear_current_source_failure(&mut state);

        let snapshot = state.snapshot(true, false);
        assert!(snapshot["diagnostics"]["lastSourceFailure"].is_null());
        assert_eq!(
            snapshot["diagnostics"]["lastSkippedTrackFailure"]["providerId"],
            "skipped"
        );
    }

    #[test]
    fn recent_track_failure_history_is_bounded_owned_and_keeps_duplicate_occurrences() {
        let track = Track {
            id: "same-recording".into(),
            title: "Exact recording".into(),
            ..Track::default()
        };
        let mut state = State {
            queue: vec![track.clone(), track],
            entries: vec!["first".into(), "second".into()],
            status: "resolving".into(),
            queue_revision: 4,
            ..State::default()
        };
        for generation in 1..=70 {
            state.generation = generation;
            state.index = (generation as usize - 1) % 2;
            state.operation_id = Some(format!("retry-{generation}"));
            record_track_failure(
                &mut state,
                generation,
                "No playable audio match was found",
                "skipped",
            );
        }
        assert_eq!(state.recent_track_failures.len(), 64);
        assert_eq!(state.recent_track_failures[0]["generation"], 7);
        assert_eq!(state.recent_track_failures[62]["entryId"], "first");
        assert_eq!(state.recent_track_failures[63]["entryId"], "second");
        assert_eq!(state.recent_track_failures[63]["queueRevision"], 4);
        assert_eq!(state.recent_track_failures[63]["operationId"], "retry-70");
        record_track_failure(
            &mut state,
            70,
            "No playable audio match was found",
            "skipped",
        );
        assert_eq!(state.recent_track_failures.len(), 64);
        state.generation = 71;
        record_track_failure(&mut state, 71, "Video has been deleted", "queue_exhausted");
        assert_eq!(
            state.recent_track_failures.last().unwrap()["outcome"],
            "queue_exhausted"
        );
        note_audio_started(&mut state);
        assert_eq!(
            state.snapshot_with_failure_history(true, false)["diagnostics"]["recentTrackFailures"]
                .as_array()
                .unwrap()
                .len(),
            64
        );
        mark_queue_changed(&mut state);
        assert!(state.recent_track_failures.is_empty());
    }

    #[test]
    fn routine_native_snapshots_omit_history_while_explicit_status_and_pages_include_it() {
        let track = Track {
            id: "recording".into(),
            title: "T".repeat(160),
            artist: "A".repeat(160),
            ..Track::default()
        };
        let failure =
            source_failure_snapshot(&track, &format!("HTTP 404 unavailable {}", "r".repeat(250)));
        let mut state = State {
            queue: vec![track],
            entries: vec!["entry-a".into()],
            status: "playing".into(),
            generation: 7,
            queue_revision: 4,
            last_skipped_track_failure: Some(failure.clone()),
            ..State::default()
        };
        let empty_control = state.snapshot(true, false);
        let empty_emit = state.snapshot(true, true);
        let mut record = failure.clone();
        record["queueRevision"] = json!(4);
        record["generation"] = json!(7);
        record["entryId"] = json!("entry-a");
        record["operationId"] = json!("operation-a");
        record["outcome"] = json!("skipped");
        record["category"] = json!("failed_with_reason");
        state.recent_track_failures = vec![record; MAX_RECENT_TRACK_FAILURES];
        // Publish uses both of these projections; neither builds then strips history.
        assert_eq!(state.snapshot(true, false), empty_control);
        assert_eq!(state.snapshot(true, true), empty_emit);
        for position in 1..=100 {
            state.position = position as f64;
            let routine = state.snapshot(true, false);
            assert!(routine["diagnostics"].get("recentTrackFailures").is_none());
            assert_eq!(routine["diagnostics"]["lastSkippedTrackFailure"], failure);
            assert!(routine.to_string().len() < 5000);
        }
        let status = state.snapshot_with_failure_history(true, true);
        let page = state.snapshot_page(true, 0, 50);
        assert_eq!(
            status["diagnostics"]["recentTrackFailures"]
                .as_array()
                .unwrap()
                .len(),
            64
        );
        assert_eq!(
            page["diagnostics"]["recentTrackFailures"]
                .as_array()
                .unwrap()
                .len(),
            64
        );
        assert_eq!(page["diagnostics"]["lastSkippedTrackFailure"], failure);
        assert!(status.to_string().len() > 30_000);
        assert_eq!(state.recent_track_failures.len(), 64);
    }

    #[test]
    fn recent_track_failure_history_excludes_cancelled_stale_and_paused_attempts() {
        let mut state = State {
            queue: vec![Track::default()],
            entries: vec!["first".into()],
            generation: 7,
            status: "resolving".into(),
            ..State::default()
        };
        record_track_failure(&mut state, 6, "HTTP 404 unavailable", "skipped");
        record_track_failure(&mut state, 7, "Playback request cancelled", "skipped");
        state.status = "paused".into();
        record_track_failure(&mut state, 7, "HTTP 404 unavailable", "skipped");
        state.status = "resolving".into();
        let (cancel, _) = watch::channel(true);
        state.cancel = Some(cancel);
        record_track_failure(&mut state, 7, "HTTP 404 unavailable", "skipped");
        assert!(state.recent_track_failures.is_empty());
    }

    #[test]
    fn stored_failure_diagnostic_is_bounded_and_redacts_signed_sources_and_credentials() {
        let failure = source_failure_snapshot(
            &Track {
                id: "spotify:track-1".into(),
                provider: "spotify".into(),
                provider_id: "track-1".into(),
                title: "Title / Version https://private.example/signed?sig=abc".into(),
                artist: "Artist".into(),
                ..Track::default()
            },
            &format!(
                "No match at https://private.example/audio?sig=abc token=secret-value Authorization: Bearer bearer-secret {}",
                "x".repeat(400)
            ),
        );
        let encoded = failure.to_string();
        assert_eq!(failure["providerId"], "track-1");
        assert_eq!(failure["title"], "Title / Version [source]");
        assert!(!encoded.contains("private.example"));
        assert!(!encoded.contains("abc"));
        assert!(!encoded.contains("secret-value"));
        assert!(!encoded.contains("bearer-secret"));
        assert!(failure["reason"].as_str().unwrap().chars().count() <= 250);
        assert_eq!(
            safe_failure_identity("https://private.example/signed?token=x"),
            None
        );
    }

    #[test]
    fn exhausted_recording_failures_ignore_metadata_words_and_advance_once() {
        let mut state = State::default();
        state.queue = vec![Track::default(), Track::default()];
        state.entries = vec!["entry-a".into(), "entry-b".into()];
        state.status = "resolving".into();
        state.generation = 7;
        state.repeat = "one".into();
        for message in [
            "No playable audio match was found for Network — Connection (Cancel Mix). No available source matched the requested recording and version.",
            "The resolved audio source identity does not match this recording",
            "Source identity changed during audio resolution; select it again",
            "Source identity changed during inspection; select it again",
            "This source has no supported audio stream",
            burrata_providers::playback_sources::SOURCE_NO_RESULTS,
            burrata_providers::playback_sources::SOURCE_IDENTITY_REJECTED,
        ] {
            state.failed_occurrence_ids.clear();
            assert_eq!(
                failed_track_next_index(&mut state, 7, message),
                Ok(Some(1)),
                "{message}"
            );
            assert_eq!(
                state.index, 0,
                "caller owns transition and generation change"
            );
        }
    }
    #[test]
    fn provider_global_failures_do_not_consume_occurrence_traversal() {
        let mut state = State::default();
        state.queue = vec![Track::default(), Track::default()];
        state.entries = vec!["entry-a".into(), "entry-b".into()];
        state.status = "buffering".into();
        state.generation = 7;
        for message in [
            "Cancelled",
            "HTTP 403 unavailable",
            "HTTP 404 unavailable",
            "HTTP 410 unavailable",
            "yt-dlp failed: ERROR: Private video. Sign in if you have been granted access",
            "yt-dlp failed: ERROR: This video has been removed",
            "HTTP 429 unavailable",
            "HTTP status 503 unavailable",
            "status code 502 resource unavailable",
            "HTTP 500 unavailable",
            "HTTP 504 unavailable",
            "rate limit: video unavailable",
            "network connection unavailable",
            "source timeout: unavailable",
            "audio output device unavailable",
            "Playback startup exceeded its 20-second playback deadline",
        ] {
            assert_eq!(
                failed_track_next_index(&mut state, 7, message),
                Err(()),
                "{message}"
            );
            assert!(state.failed_occurrence_ids.is_empty());
        }
        let (cancel, _) = watch::channel(true);
        state.cancel = Some(cancel);
        assert_eq!(
            failed_track_next_index(&mut state, 7, "HTTP 403 unavailable"),
            Err(())
        );
        assert!(
            state.failed_occurrence_ids.is_empty(),
            "a cancelled resolver must not consume occurrences"
        );
    }
    #[test]
    fn distinct_resolver_outcomes_advance_and_record_the_exact_failure_category() {
        for (reason, category) in [
            (
                burrata_providers::playback_sources::SOURCE_NO_RESULTS,
                "no_audio_results",
            ),
            (
                burrata_providers::playback_sources::SOURCE_IDENTITY_REJECTED,
                "recording_identity_unverified",
            ),
            (
                burrata_providers::playback_sources::SOURCE_MISSING_DURATION,
                "recording_identity_unverified",
            ),
        ] {
            let mut state = State::default();
            state.queue = vec![
                Track {
                    id: "recording-a".into(),
                    ..Track::default()
                },
                Track {
                    id: "recording-b".into(),
                    ..Track::default()
                },
            ];
            state.entries = vec!["entry-a".into(), "entry-b".into()];
            state.status = "buffering".into();
            state.generation = 7;
            record_track_failure(&mut state, 7, reason, "skipped");
            assert_eq!(state.recent_track_failures.len(), 1);
            assert_eq!(state.recent_track_failures[0]["category"], category);
            assert_eq!(failed_track_next_index(&mut state, 7, reason), Ok(Some(1)));
            assert_eq!(
                track_failure_category(&format!("Network failure: {reason}")),
                "failed_with_reason"
            );
            assert!(!should_skip_failed_track(&format!(
                "Network failure: {reason}"
            )));
        }
    }

    #[test]
    fn deadline_requires_current_active_uncancelled_generation_and_seek_epoch() {
        let mut state = State::default();
        state.status = "buffering".into();
        state.generation = 7;
        state.seek_watchdog_epoch = 3;
        assert_eq!(
            deadline_failure_for_active_operation(&state, 7, Some(3)),
            Some("Playback seek timed out")
        );
        assert_eq!(
            deadline_failure_for_active_operation(&state, 7, None),
            Some(burrata_core::playback_failure::STARTUP_BUFFERING_TIMEOUT)
        );
        assert_eq!(
            deadline_failure_for_active_operation(&state, 6, Some(3)),
            None
        );
        assert_eq!(
            deadline_failure_for_active_operation(&state, 7, Some(2)),
            None
        );
        state.status = "resolving".into();
        assert_eq!(
            deadline_failure_for_active_operation(&state, 7, None),
            Some("Playback startup timed out")
        );
        state.status = "paused".into();
        assert_eq!(
            deadline_failure_for_active_operation(&state, 7, Some(3)),
            None
        );
        state.status = "buffering".into();
        let (cancel, _) = watch::channel(true);
        state.cancel = Some(cancel);
        assert_eq!(
            deadline_failure_for_active_operation(&state, 7, Some(3)),
            None
        );
    }

    #[test]
    fn crossfade_progress_rejects_stale_generations_and_clears_at_completion() {
        let mut state = State::default();
        state.generation = 9;
        state.status = "playing".into();
        state.crossfade_transition = Some(NativeCrossfadeTransition {
            from_generation: 8,
            to_generation: 9,
            from_entry: "from".into(),
            to_entry: "to".into(),
            progress: 0.0,
        });
        assert_eq!(update_crossfade_progress(&mut state, 7, 9, 0.5), None);
        assert_eq!(update_crossfade_progress(&mut state, 8, 10, 0.5), None);
        assert_eq!(update_crossfade_progress(&mut state, 8, 9, f64::NAN), None);
        assert_eq!(
            update_crossfade_progress(&mut state, 8, 9, 0.5),
            Some(false)
        );
        let snapshot = state.snapshot(true, false);
        assert_eq!(
            snapshot["transition"],
            json!({"fromEntryId":"from","toEntryId":"to","progress":0.5})
        );
        assert_eq!(update_crossfade_progress(&mut state, 8, 9, 1.0), Some(true));
        assert!(state.crossfade_transition.is_none());
        assert_eq!(update_crossfade_progress(&mut state, 8, 9, 1.0), None);
    }

    #[test]
    fn failed_catalog_local_decoder_gets_one_scoped_remote_attempt() {
        let mut state = State::default();
        let mut track = Track::default();
        track.id = "spotify:track:one".into();
        track.provider = "spotify".into();
        track.source_url = "https://open.spotify.com/track/one".into();
        track.local_path = Some("/registered/broken.wav".into());
        state.queue = vec![track];
        state.quality = json!({"sourceKind":"localAsset"});
        let settings = burrata_core::models::Settings::default();
        assert!(can_bypass_failed_local(
            &state,
            &settings,
            "decoder failed",
            RecoveryTrigger::OutputFailed
        ));
        state.bypass_failed_local = true;
        assert!(!can_bypass_failed_local(
            &state,
            &settings,
            "decoder failed",
            RecoveryTrigger::OutputFailed
        ));
        state.bypass_failed_local = false;
        state.explicit_source = true;
        assert!(!can_bypass_failed_local(
            &state,
            &settings,
            "decoder failed",
            RecoveryTrigger::OutputFailed
        ));
        state.explicit_source = false;
        state.queue[0].provider = "local".into();
        assert!(!can_bypass_failed_local(
            &state,
            &settings,
            "decoder failed",
            RecoveryTrigger::OutputFailed
        ));
        state.queue[0].provider = "spotify".into();
        assert!(!can_bypass_failed_local(
            &state,
            &settings,
            "output device unavailable",
            RecoveryTrigger::OutputFailed
        ));
        assert!(!can_bypass_failed_local(
            &state,
            &settings,
            "Cancelled",
            RecoveryTrigger::OutputFailed
        ));
        for failure in [
            "audio sink failed",
            "CPAL failed",
            "disk full",
            "local file: no space left",
            "read-only file system",
        ] {
            assert!(
                !can_bypass_failed_local(&state, &settings, failure, RecoveryTrigger::OutputFailed),
                "{failure}"
            );
        }
        assert!(can_bypass_failed_local(
            &state,
            &settings,
            "local file: permission denied",
            RecoveryTrigger::OutputFailed
        ));
        state.request_started = Instant::now() - state.startup_budget - Duration::from_secs(1);
        assert!(!can_bypass_failed_local(
            &state,
            &settings,
            "decoder failed",
            RecoveryTrigger::OutputFailed
        ));
        state.first_audio_ms = Some(20);
        assert!(can_bypass_failed_local(
            &state,
            &settings,
            "decoder failed",
            RecoveryTrigger::OutputFailed
        ));
        state.recovery_deadline = Some(Instant::now() - Duration::from_millis(1));
        assert!(!can_bypass_failed_local(
            &state,
            &settings,
            "decoder failed",
            RecoveryTrigger::OutputFailed
        ));
    }

    #[test]
    fn settings_change_cancels_paused_preparation_but_preserves_audible_transition() {
        let (mut state, owner, receiver) = preparation_fixture();
        state.status = "paused".into();
        assert_eq!(
            invalidate_preload_for_settings_change(&mut state),
            Some((41, None, false))
        );
        assert!(*receiver.borrow());
        assert!(state.preload_cancel.is_none());
        assert!(!preload_preparation_is_current(&state, &owner));

        let (mut state, _, receiver) = preparation_fixture();
        state.status = "paused".into();
        state.crossfade_transition = Some(NativeCrossfadeTransition {
            from_generation: 40,
            to_generation: 41,
            from_entry: "from".into(),
            to_entry: "to".into(),
            progress: 0.5,
        });
        assert_eq!(invalidate_preload_for_settings_change(&mut state), None);
        assert!(!*receiver.borrow());
        assert!(state.preload_cancel.is_some());
        assert_eq!(state.crossfade_transition.as_ref().unwrap().progress, 0.5);
    }

    #[test]
    fn exhausted_transport_and_decoder_failures_advance_once_but_system_failures_do_not() {
        let mut state = State::default();
        state.queue = vec![Track::default(), Track::default()];
        state.entries = vec!["first".into(), "second".into()];
        state.status = "buffering".into();
        state.generation = 7;
        state.repeat = "all".into();
        for message in [
            "Native HTTP request failed: connection reset",
            "Audio stream ended before the recording finished",
            "Audio stalled for five seconds",
            "decoder failed",
            "Audio source extraction timed out",
            "Local file is missing or has changed. Reconnect its folder or choose another file.",
            "Local audio is not registered in the library",
        ] {
            state.failed_occurrence_ids.clear();
            state.index = 0;
            assert_eq!(
                failed_track_next_index_exhausted(&mut state, 7, message),
                Ok(Some(1)),
                "{message}"
            );
            state.index = 1;
            assert_eq!(
                failed_track_next_index_exhausted(&mut state, 7, message),
                Ok(None),
                "{message}"
            );
        }
        for message in [
            "Cancelled by user",
            "could not open audio output device",
            "no space left on device",
        ] {
            state.failed_occurrence_ids.clear();
            assert_eq!(
                failed_track_next_index_exhausted(&mut state, 7, message),
                Err(()),
                "{message}"
            );
            assert!(state.failed_occurrence_ids.is_empty());
        }
        state.status = "paused".into();
        assert_eq!(
            failed_track_next_index_exhausted(&mut state, 7, "decoder failed"),
            Err(())
        );
    }

    #[test]
    fn failure_traversal_rechecks_cancellation_after_initial_failure_eligibility() {
        let mut state = State::default();
        state.queue = vec![Track::default(), Track::default()];
        state.entries = vec!["entry-a".into(), "entry-b".into()];
        state.status = "buffering".into();
        state.generation = 7;
        let message = "No playable audio match was found";
        assert!(
            should_skip_failed_track(message),
            "resolver result initially qualifies for an occurrence skip"
        );

        let (cancel, _cancel_rx) = watch::channel(false);
        state.cancel = Some(cancel.clone());
        cancel.send(true).unwrap();
        assert_eq!(failed_track_next_index(&mut state, 7, message), Err(()));
        assert!(
            state.failed_occurrence_ids.is_empty(),
            "cancellation before the state-locked traversal cannot consume the occurrence"
        );
        assert!(
            state.recent_track_failures.is_empty(),
            "cancellation is not queue exhaustion"
        );
    }

    #[test]
    fn track_specific_failures_skip_once_but_global_failures_stop() {
        let mut state = State::default();
        state.queue = (0..4)
            .map(|index| Track {
                id: format!("track-{index}"),
                title: format!("Track {index}"),
                ..Track::default()
            })
            .collect();
        state.entries = (0..4).map(|index| format!("entry-{index}")).collect();
        state.index = 1;
        state.generation = 7;
        state.status = "buffering".into();
        state.repeat = "one".into();

        assert_eq!(
            failed_track_next_index(&mut state, 7, "Video has been deleted"),
            Ok(Some(2))
        );
        assert_eq!(
            state.index, 1,
            "skip selection must not mutate the active index"
        );
        assert_eq!(
            state.generation, 7,
            "the caller changes generation when starting next"
        );
        assert_eq!(state.failed_occurrence_ids.len(), 1);

        for message in [
            "network connection timed out",
            "could not open audio output device",
            "Cancelled by user",
        ] {
            assert_eq!(failed_track_next_index(&mut state, 7, message), Err(()));
        }
        assert_eq!(
            failed_track_next_index(
                &mut state,
                7,
                burrata_providers::playback_sources::SOURCE_NO_RESULTS
            ),
            Ok(Some(2)),
            "only an exhausted, track-specific no-match result may advance"
        );
        state.status = "paused".into();
        assert_eq!(
            failed_track_next_index(&mut state, 7, "HTTP 404 unavailable"),
            Err(()),
            "a paused/cancelled item must not auto-advance"
        );
        state.status = "buffering".into();
        assert_eq!(
            failed_track_next_index(&mut state, 6, "HTTP 404 unavailable"),
            Err(())
        );
    }

    #[test]
    fn queued_native_pause_seek_resume_preserve_root_and_stop_releases_it() {
        let mut state = State::default();
        state.queued_operation_id = Some("album-job".into());
        for action in ["pause", "seek", "resume"] {
            finish_external_queued_owner(&mut state, action);
            assert_eq!(state.queued_operation_id.as_deref(), Some("album-job"));
        }
        assert_eq!(state.queued_intent_epoch, 2);
        finish_external_queued_owner(&mut state, "stop");
        assert!(state.queued_operation_id.is_none());
    }
    #[test]
    fn queued_native_nineteen_occurrences_retain_root_through_finite_exhaustion() {
        let mut state = State::default();
        state.queued_operation_id = Some("album-job".into());
        state.queue = (0..19)
            .map(|i| Track {
                id: if i == 1 {
                    "track-0".into()
                } else {
                    format!("track-{i}")
                },
                title: format!("Track {i}"),
                ..Default::default()
            })
            .collect();
        state.entries = (0..19).map(|i| format!("entry-{i}")).collect();
        state.status = "resolving".into();
        state.repeat = "all".into();
        for index in 0..19 {
            state.generation += 1;
            let generation = state.generation;
            begin_operation(
                &mut state,
                Some(&format!("attempt-{index}")),
                "transition",
                Instant::now(),
                None,
                None,
                None,
            );
            let next = failed_track_next_index(
                &mut state,
                generation,
                "No playable audio match was found",
            )
            .unwrap();
            assert_eq!(next, if index < 18 { Some(index + 1) } else { None });
            record_track_failure(
                &mut state,
                generation,
                "No playable audio match was found",
                if next.is_some() {
                    "skipped"
                } else {
                    "queue_exhausted"
                },
            );
            if let Some(next) = next {
                state.index = next;
            }
        }
        assert_eq!(state.failed_occurrence_ids.len(), 19);
        assert_eq!(state.recent_track_failures.len(), 19);
        assert!(state
            .recent_track_failures
            .iter()
            .all(|f| f["operationId"] == "album-job"));
        assert_eq!(
            state.recent_track_failures.last().unwrap()["outcome"],
            "queue_exhausted"
        );
        assert!(!state.natural_queue_end);
    }
    #[test]
    fn queued_root_survives_attempt_trace_transition_and_owns_failure_occurrence() {
        let mut state = State::default();
        state.status = "resolving".into();
        state.queued_operation_id = Some("album-job".into());
        state.queue = vec![Track {
            id: "same".into(),
            title: "Title".into(),
            artist: "Artist".into(),
            ..Default::default()
        }];
        state.entries = vec!["occurrence-1".into()];
        state.generation = 12;
        begin_operation(
            &mut state,
            Some("new-attempt"),
            "transition",
            Instant::now(),
            None,
            None,
            None,
        );
        record_track_failure(
            &mut state,
            12,
            "No playable audio match was found",
            "queue_exhausted",
        );
        assert_eq!(state.operation_id.as_deref(), Some("new-attempt"));
        assert_eq!(state.queued_operation_id.as_deref(), Some("album-job"));
        assert_eq!(state.recent_track_failures[0]["operationId"], "album-job");
        assert_eq!(state.recent_track_failures[0]["entryId"], "occurrence-1");
    }
    #[test]
    fn exhausted_mid_track_recovery_keeps_the_audible_occurrence_selected() {
        let mut state = State::default();
        state.generation = 4;
        state.status = "resolving".into();
        state.queue = vec![Track::default(), Track::default()];
        state.entries = vec!["playing".into(), "next".into()];
        state.position = 104.5;
        state.first_audio_ms = Some(300);
        let denied = "Audio source access was denied (HTTP 403)";
        assert_eq!(
            failed_track_next_index_exhausted(&mut state, 4, denied),
            Err(())
        );
        assert_eq!(state.index, 0);
        assert_eq!(state.position, 104.5);
        assert!(state.failed_occurrence_ids.is_empty());

        state.recorded = true;
        reset_failed_resume_diagnostics(&mut state);
        assert_eq!(
            failed_track_next_index_exhausted(&mut state, 4, denied),
            Err(())
        );
        state.recorded = false;
        assert_eq!(
            failed_track_next_index_exhausted(&mut state, 4, denied),
            Ok(Some(1))
        );
    }

    #[test]
    fn failed_track_skips_exhaust_each_occurrence_once_without_repeat_all_loops() {
        let duplicate = Track {
            id: "duplicate-track".into(),
            title: "Same track".into(),
            ..Track::default()
        };
        let mut state = State::default();
        state.queue = vec![
            duplicate.clone(),
            duplicate.clone(),
            duplicate.clone(),
            duplicate,
        ];
        state.entries = vec![
            "occurrence-a".into(),
            "occurrence-b".into(),
            "occurrence-c".into(),
            "occurrence-d".into(),
        ];
        state.generation = 4;
        state.status = "resolving".into();
        state.repeat = "all".into();

        let mut selected = Vec::new();
        for expected in [1, 2, 3] {
            let next = failed_track_next_index(&mut state, 4, "No playable audio match was found");
            assert_eq!(next, Ok(Some(expected)));
            record_track_failure(
                &mut state,
                4,
                "No playable audio match was found",
                "skipped",
            );
            selected.push(state.entries[state.index].clone());
            state.index = expected;
        }
        assert_eq!(
            failed_track_next_index(&mut state, 4, "No playable audio match was found"),
            Ok(None)
        );
        record_track_failure(
            &mut state,
            4,
            "No playable audio match was found",
            "queue_exhausted",
        );
        selected.push(state.entries[state.index].clone());
        assert_eq!(
            selected,
            [
                "occurrence-a",
                "occurrence-b",
                "occurrence-c",
                "occurrence-d"
            ]
        );
        assert_eq!(state.recent_track_failures.len(), 4);
        assert_eq!(
            state
                .recent_track_failures
                .iter()
                .map(|item| item["entryId"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "occurrence-a",
                "occurrence-b",
                "occurrence-c",
                "occurrence-d"
            ]
        );
        assert_eq!(
            state.recent_track_failures.last().unwrap()["outcome"],
            "queue_exhausted"
        );
        assert!(
            !state.natural_queue_end,
            "failed queue exhaustion must not authorize natural-end radio continuation"
        );

        note_audio_started(&mut state);
        assert_eq!(
            state.failed_occurrence_ids.len(),
            4,
            "brief audio must not reset an exhausted failure traversal"
        );
        assert_eq!(
            failed_track_next_index(&mut state, 4, "Video has been deleted"),
            Ok(None)
        );
    }

    #[test]
    fn whole_source_recovery_only_retries_after_audio_began() {
        let mut state = State::default();
        state.candidate = Some(Candidate::default());
        assert!(!can_retry_failed_stream(&state, "decoder failed"));
        state.first_audio_ms = Some(250);
        assert!(can_retry_failed_stream(&state, "decoder failed"));
        assert!(!can_retry_failed_stream(
            &state,
            "audio output device disconnected"
        ));
        assert!(!can_retry_failed_stream(&state, "Cancelled by user"));
        state.recovery = 2;
        assert!(!can_retry_failed_stream(&state, "decoder failed"));
    }

    #[test]
    fn startup_http_recovery_is_bounded_to_transport_and_original_deadline() {
        let mut state = State::default();
        state.candidate = Some(Candidate::default());
        for message in [
            "Native HTTP byte range: HTTP 403 on initial media response",
            "Native HTTP byte range: HTTP 503 on initial media response",
            "Native HTTP request failed: connection reset",
            "Native HTTP request failed: error sending request",
            "Native HTTP request failed: error decoding response body",
            "Native HTTP byte range: media response is empty",
        ] {
            assert!(
                can_retry_failed_stream_at_stage(&state, message, true),
                "{message}"
            );
            assert!(!can_retry_failed_stream_at_stage(&state, message, false));
        }
        assert!(!can_retry_failed_stream_at_stage(
            &state,
            "output device unavailable",
            true
        ));
        assert!(!can_retry_failed_stream_at_stage(&state, "Cancelled", true));
        state.recovery = 2;
        assert!(!can_retry_failed_stream_at_stage(
            &state,
            "Native HTTP byte range: HTTP 403 on initial media response",
            true
        ));
        state.recovery = 0;
        state.request_started = Instant::now() - state.startup_budget - Duration::from_secs(1);
        assert!(!can_retry_failed_stream_at_stage(
            &state,
            "Native HTTP byte range: HTTP 403 on initial media response",
            true
        ));
    }

    #[test]
    fn startup_denied_fresh_url_allows_one_bounded_fallback_for_unlocked_source() {
        let first_failure_at = Instant::now();
        let mut state = State::default();
        state.queue = vec![Track {
            id: "track-stale-youtube".into(),
            provider: "spotify".into(),
            ..Track::default()
        }];
        let selected = Candidate {
            id: "youtube:video-stale".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        state.candidate = Some(selected.clone());
        state.request_started = first_failure_at;
        state.startup_budget = Duration::from_secs(20);

        // The first native HTTP 403 is the production failure trigger. Its
        // recurring-stall helper records the matching track/source pair.
        assert!(can_retry_failed_stream_at_stage(
            &state,
            "Native HTTP byte range: HTTP 403 on initial media response",
            true,
        ));
        assert_eq!(
            record_recurring_transport_stall(&mut state, first_failure_at),
            RecurringStallDecision::NoRepeatedStall,
        );
        assert_eq!(
            state.recent_stall,
            Some((
                "track-stale-youtube".into(),
                "youtube:youtube:video-stale".into(),
                first_failure_at,
            )),
        );

        // recover_failure increments this after retaining candidate/recent_stall;
        // start(resume=true) does not clear that history before resolving again.
        state.recovery += 1;
        assert_eq!(
            state
                .candidate
                .as_ref()
                .map(|candidate| (&candidate.provider, &candidate.id)),
            Some((&selected.provider, &selected.id))
        );
        let denied = "Audio source access was denied (HTTP 403)";
        assert!(can_retry_failed_stream_at_stage(&state, denied, false));
        let settings = burrata_core::models::Settings::default();
        assert!(recovery_should_replace_source(
            2,
            false,
            state.track().unwrap(),
            &settings,
            false,
            0,
        ));

        let original_stall = state.recent_stall.clone();
        state.candidate = Some(Candidate {
            id: "youtube:other-video".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        });
        assert!(!can_retry_failed_stream_at_stage(&state, denied, false));
        state.candidate = Some(selected.clone());
        assert!(!can_retry_failed_stream_at_stage(
            &state,
            "The resolved audio source identity does not match this recording",
            false,
        ));
        state.recovery = 2;
        assert!(!can_retry_failed_stream_at_stage(&state, denied, false));
        state.recovery = 1;
        state.recent_stall = None;
        assert!(!can_retry_failed_stream_at_stage(&state, denied, false));
        state.recent_stall = original_stall;

        let mut locked_track = state.track().unwrap().clone();
        locked_track.provenance = json!({"explicitSourceLock":true});
        state.queue[0] = locked_track;
        assert!(can_retry_failed_stream_at_stage(&state, denied, false));
        assert!(!recovery_should_replace_source(
            2,
            false,
            state.track().unwrap(),
            &settings,
            false,
            0,
        ));

        state.request_started = first_failure_at - state.startup_budget - Duration::from_millis(1);
        assert!(!can_retry_failed_stream_at_stage(&state, denied, false));
    }

    #[test]
    fn seek_metrics_do_not_reuse_track_start_timing() {
        let mut state = State::default();
        state.first_audio_ms = Some(12_345);
        state.seek_requested = Some(Instant::now());
        note_audio_started(&mut state);
        assert!(state.seek_first_audio_ms.is_some());
        assert!(state.seek_requested.is_none());
        assert_eq!(state.first_audio_ms, Some(12_345));
        reset_failed_resume_diagnostics(&mut state);
        assert!(state.seek_first_audio_ms.is_none());
    }

    #[test]
    fn failed_resume_clears_stale_attempt_metrics_but_paused_resume_keeps_them() {
        let mut state = State::default();
        state.position = 37.;
        state.status = "paused".into();
        state.recovery = 2;
        state.first_audio_ms = Some(12_345);
        state.source_ready_ms = Some(10_000);
        state.buffering_count = 4;
        let _ = state.resume_target();
        assert_eq!(state.recovery, 2);
        assert_eq!(state.first_audio_ms, Some(12_345));
        assert_eq!(state.buffering_count, 4);

        state.status = "failed".into();
        reset_failed_resume_diagnostics(&mut state);
        assert_eq!(state.recovery, 0);
        assert_eq!(state.first_audio_ms, None);
        assert_eq!(state.source_ready_ms, None);
        assert_eq!(state.buffering_count, 0);
        assert_eq!(state.resume_target(), (37., false, true));
    }

    #[test]
    fn resumed_stall_budget_starts_after_buffering_grace_but_startup_stays_bounded() {
        let now = Instant::now();
        let mut state = State::default();
        state.startup_budget = Duration::from_secs(20);
        state.first_audio_ms = Some(250);
        state.position = 37.;
        state.recent_stall = Some(("recording".into(), "candidate".into(), now));
        state.recovery_deadline = Some(now - Duration::from_secs(1));
        arm_native_stall_resume(&mut state, now, true);
        assert!(
            state.recovery_deadline.is_none(),
            "buffering grace must not consume a future source refresh budget"
        );
        assert_eq!(state.recovered_audio_since, Some((now, 37.)));
        arm_native_stall_resume(&mut state, now, false);
        assert_eq!(
            restart_deadline(&state),
            now + burrata_core::playback_policy::RECOVERY_BUDGET
        );
        state.first_audio_ms = None;
        arm_native_stall_resume(&mut state, now, false);
        assert_eq!(restart_deadline(&state), now + state.startup_budget);
        state.recent_stall = None;
        let previous_deadline = state.recovery_deadline;
        arm_native_stall_resume(&mut state, now, true);
        assert_eq!(
            state.recovery_deadline, previous_deadline,
            "unrelated resume deadlines must remain owned by their original operation"
        );
    }

    #[test]
    fn finite_remote_eof_far_short_of_decoded_duration_requires_recovery() {
        let mut state = State::default();
        state.output_ready = true;
        state.steady_http_stream = true;
        state.first_audio_ms = Some(0);
        state.candidate = Some(Candidate {
            provider: "monochrome".into(),
            ..Default::default()
        });
        state.duration = 226.;
        state.position = 39.339;
        assert!(
            !ended_prematurely(&state),
            "a catalog duration alone must not trigger a redundant full-source retry"
        );
        state.duration_verified = true;
        assert!(ended_prematurely(&state));
        assert!(can_retry_failed_stream(
            &state,
            "Audio stream ended before the recording finished"
        ));
        state.position = 224.;
        assert!(!ended_prematurely(&state));
        state.position = 39.339;
        state.steady_http_stream = false;
        assert!(!ended_prematurely(&state));
    }

    #[test]
    fn legacy_el_diapazon_uses_parent_bounds_and_chapter_duration() {
        let mut chapter = Track {
            id: "chapter:youtube:G2SCdfq4ZvA:chapter-5".into(),
            provider: "chapter".into(),
            provider_id: "youtube:G2SCdfq4ZvA:chapter-5".into(),
            source_url: "https://www.youtube.com/watch?v=G2SCdfq4ZvA".into(),
            title: "El Diapazón".into(),
            duration_seconds: Some(2804.0),
            local_availability: "missing".into(),
            provenance: json!({"chapter":{"startSeconds":1556,"endSeconds":1835,"parentTitle":"Gia Fu — Sueño Afro-Cubano","parentDurationSeconds":2804}}),
            ..Track::default()
        };
        burrata_providers::chapter_hydration::hydrate_chapter_range(&mut chapter).unwrap();
        let candidate =
            burrata_providers::playback_sources::linked_candidate_for_tests(&chapter).unwrap();
        assert_eq!(candidate.id, "youtube:G2SCdfq4ZvA");
        assert_eq!(
            source_bounds_for_asset(&chapter, None),
            (1556.0, Some(1835.0))
        );
        assert_eq!(chapter.duration_seconds, Some(279.0));
        assert_eq!(
            source_bounds_for_asset(&chapter, Some(&chapter_asset(&chapter, "excerpt"))),
            (0.0, Some(279.0))
        );

        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::open_test_store(&directory.path().join("legacy-chapter.sqlite")).unwrap();
        for start in [1556.04, 1557.0] {
            chapter.provenance["chapter"]["startSeconds"] = json!(start);
            assert!(validate_activation_track(&store, &chapter, None).is_ok());
            burrata_providers::chapter_hydration::hydrate_chapter_range(&mut chapter).unwrap();
            assert_eq!(
                source_bounds_for_asset(&chapter, None),
                (1556.0, Some(1835.0))
            );
            assert_eq!(chapter.duration_seconds, Some(279.0));
        }

        chapter.playback_range = None;
        chapter.provenance["chapter"]["startSeconds"] = json!(1556);
        chapter.provenance["chapter"]["parentDurationSeconds"] = json!(1834.6);
        assert!(validate_activation_track(&store, &chapter, None).is_ok());
        burrata_providers::chapter_hydration::hydrate_chapter_range(&mut chapter).unwrap();
        assert_eq!(
            source_bounds_for_asset(&chapter, None),
            (1556.0, Some(1835.0))
        );
        assert!(validate_activation_track(&store, &chapter, None).is_ok());

        chapter.playback_range = None;
        chapter.provenance["chapter"]["endSeconds"] = json!(1556);
        assert!(validate_activation_track(&store, &chapter, None).is_err());
    }

    #[test]
    fn chapter_start_and_preload_bounds_distinguish_parent_files_from_cropped_assets() {
        let chapter = chapter_track();
        let parent_asset = burrata_core::models::LocalAsset {
            track: Track {
                id: "spotify:parent".into(),
                provider: "spotify".into(),
                provider_id: "parent".into(),
                ..Track::default()
            },
            processing: "original audio codec preserved".into(),
            ..chapter_asset(&chapter, "original audio codec preserved")
        };
        let excerpt_asset = chapter_asset(&chapter, "excerpt");

        assert_eq!(
            source_bounds_for_asset(&chapter, Some(&parent_asset)),
            (120., Some(150.))
        );
        assert_eq!(
            source_bounds_for_asset(&chapter, Some(&excerpt_asset)),
            (0., Some(30.))
        );
        assert_eq!(source_bounds_for_asset(&chapter, None), (120., Some(150.)));

        // Both initial loads and gapless preloads call source_bounds(), which
        // delegates to this tested file-aware mapping.
        assert_eq!(
            source_bounds_for_asset(&chapter, Some(&parent_asset)).0,
            120.
        );
        assert_eq!(
            source_bounds_for_asset(&chapter, Some(&excerpt_asset)).1,
            Some(30.)
        );
    }
    #[test]
    fn play_after_queue_end_restarts_instead_of_resuming_exhausted_output() {
        let mut state = State::default();
        state.status = "ended".into();
        state.position = 190.31;
        state.duration = 190.52;
        state.output_ready = true;
        assert_eq!(state.resume_target(), (0., false, false));
        state.status = "paused".into();
        assert_eq!(state.resume_target(), (190.31, true, true));
        state.output_ready = false;
        state.position = 42.;
        assert_eq!(state.resume_target(), (42., false, true));
    }
    #[test]
    fn restored_position_at_track_end_settles_like_a_natural_end() {
        let track = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            duration_seconds: Some(200.),
            ..Default::default()
        };
        let saved = |index: u64, position: f64, repeat: &str| json!({"tracks":[track("a"), track("b")],"index":index,"position":position,"repeat":repeat});
        // Last entry within 0.5 s of the end: finished, nothing to resolve.
        let mut state = State::default();
        restore_state(&mut state, &saved(1, 199.6, "off")).unwrap();
        assert_eq!(state.status, "ended");
        assert!(state.natural_queue_end);
        assert_eq!(state.position, 0.);
        // Non-last entry: the next entry from zero, paused like any restore.
        let mut state = State::default();
        restore_state(&mut state, &saved(0, 200., "off")).unwrap();
        assert_eq!(
            (state.status.as_str(), state.index, state.position),
            ("paused", 1, 0.)
        );
        // Repeat all wraps; repeat one replays the same entry.
        let mut state = State::default();
        restore_state(&mut state, &saved(1, 199.5, "all")).unwrap();
        assert_eq!((state.status.as_str(), state.index), ("paused", 0));
        let mut state = State::default();
        restore_state(&mut state, &saved(1, 199.5, "one")).unwrap();
        assert_eq!(
            (state.status.as_str(), state.index, state.position),
            ("paused", 1, 0.)
        );
        // Just short of the tolerance keeps the saved position.
        let mut state = State::default();
        restore_state(&mut state, &saved(1, 199.4, "off")).unwrap();
        assert_eq!(
            (state.status.as_str(), state.index, state.position),
            ("paused", 1, 199.4)
        );
        // Unknown duration cannot be judged.
        let mut state = State::default();
        let mut unknown = saved(0, 500., "off");
        unknown["tracks"][0]["durationSeconds"] = json!(null);
        restore_state(&mut state, &unknown).unwrap();
        assert_eq!(
            (state.status.as_str(), state.index, state.position),
            ("paused", 0, 500.)
        );
    }

    #[test]
    fn restored_snapshot_at_track_end_is_finished_without_resolution() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("snapshot.sqlite")).unwrap();
        let mut state = State::default();
        let queue = vec![Track {
            id: "a".into(),
            duration_seconds: Some(120.),
            ..Default::default()
        }];
        replace_play_queue(&mut state, queue, 0);
        state.position = 119.8;
        state.status = "paused".into();
        let info = take_queue_snapshot(&mut state).unwrap();
        let id = info["snapshotId"].as_str().unwrap().to_owned();
        state.position = 3.;
        state.status = "playing".into();
        restore_queue_snapshot_state(&mut state, &store, &id, None).unwrap();
        assert!(settle_restored_track_end(&mut state));
        assert_eq!(state.status, "ended");
        assert!(state.natural_queue_end);
        assert_eq!(state.position, 0.);
    }

    #[test]
    fn restore_command_decision_settles_end_of_queue_and_paused_radio_without_resolution() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("snapshot.sqlite")).unwrap();
        // End-of-track snapshot restored with resume=true (the command path).
        let mut state = State::default();
        replace_play_queue(
            &mut state,
            vec![Track {
                id: "a".into(),
                duration_seconds: Some(120.),
                ..Default::default()
            }],
            0,
        );
        state.position = 119.8;
        let id = take_queue_snapshot(&mut state).unwrap()["snapshotId"]
            .as_str()
            .unwrap()
            .to_owned();
        state.position = 3.;
        let (_, paused) =
            restore_queue_snapshot_state(&mut state, &store, &id, Some(true)).unwrap();
        assert!(restore_needs_no_resolution(&mut state, paused));
        assert_eq!(state.status, "ended");
        // A paused occurrence keeps its position but cannot resume stale output.
        let mut mid = State::default();
        replace_play_queue(
            &mut mid,
            vec![Track {
                id: "b".into(),
                duration_seconds: Some(120.),
                ..Default::default()
            }],
            0,
        );
        mid.position = 30.;
        let id = take_queue_snapshot(&mut mid).unwrap()["snapshotId"]
            .as_str()
            .unwrap()
            .to_owned();
        let (_, paused) = restore_queue_snapshot_state(&mut mid, &store, &id, Some(false)).unwrap();
        mid.output_ready = true;
        mid.session = "old".into();
        mid.operation_id = Some("old".into());
        assert!(restore_needs_no_resolution(&mut mid, paused));
        assert_eq!(mid.status, "paused");
        assert!(mid.session.is_empty() && mid.operation_id.is_none());
        assert_eq!(mid.resume_target(), (30., false, true));
        for provider in ["youtube", "deezer", "local", "radio"] {
            mid.queue[0].provider = provider.into();
            mid.position = 30.;
            assert!(restore_needs_no_resolution(&mut mid, true));
            assert_eq!(
                mid.resume_target().0,
                if provider == "radio" { 0. } else { 30. }
            );
            assert!(!restore_needs_no_resolution(&mut mid, false));
        }
    }

    #[test]
    fn finished_queue_survives_restore_and_replays_current_track_from_zero() {
        let mut state = State::default();
        restore_state(&mut state, &json!({"tracks":[Track{id:"a".into(),title:"A".into(),..Default::default()}],"index":0,"position":190.31,"finished":true})).unwrap();
        assert_eq!(state.status, "ended");
        assert_eq!(state.track().unwrap().id, "a");
        assert_eq!(state.resume_target(), (0., false, false));
    }
    #[test]
    fn restore_is_paused_and_preserves_duplicate_entries() {
        let mut s = State::default();
        let track = Track {
            id: "a".into(),
            title: "A".into(),
            duration_seconds: Some(127.626),
            ..Default::default()
        };
        restore_state(
            &mut s,
            &json!({"tracks":[track.clone(),track],"index":1,"position":12.,"volume":0.5}),
        )
        .unwrap();
        assert_eq!(s.status, "paused");
        assert_eq!(s.index, 1);
        assert_eq!(s.position, 12.);
        assert_eq!(s.snapshot(true, false)["duration"], 127.626);
        assert_ne!(s.entries[0], s.entries[1]);
    }
    #[test]
    fn checkpoint_restore_preserves_the_exact_duplicate_occurrence() {
        let duplicate = Track {
            id: "duplicate".into(),
            ..Track::default()
        };
        let mut original = State::default();
        original.queue = vec![duplicate.clone(), duplicate];
        original.entries = vec!["first-occurrence".into(), "second-occurrence".into()];
        original.queue_revision = 42;
        original.index = 1;
        original.position = 12.5;
        original.status = "playing".into();
        original
            .failed_occurrence_ids
            .insert("first-occurrence".into());
        let state = Mutex::new(original);
        let checkpoint = std::cell::RefCell::new((Value::Null, Value::Null));
        persist_playback_state(
            &state,
            &Mutex::new(()),
            |queue, session| {
                *checkpoint.borrow_mut() = (queue.unwrap().clone(), session.unwrap().clone());
                Ok::<(), ()>(())
            },
            || {},
        );
        let (queue, mut session) = checkpoint.into_inner();
        // The occurrence ID, not a stale numeric index, selects duplicate tracks.
        session["index"] = json!(0);
        merge_persisted_queue(&mut session, &queue).unwrap();
        let mut restored = State::default();
        restore_state(&mut restored, &session).unwrap();
        assert_eq!(
            restored.entries,
            vec!["first-occurrence", "second-occurrence"]
        );
        assert_eq!(restored.index, 1);
        assert_eq!(restored.queue_revision, 42);
        assert_eq!(restored.position, 12.5);
        assert_eq!(restored.status, "paused");
        assert!(restored.failed_occurrence_ids.is_empty());
        assert!(restored.recent_track_failures.is_empty());
    }

    #[test]
    fn chapter_checkpoint_hydrates_only_the_selected_occurrence() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/step-b-chapter-checkpoint.json"
        ))
        .unwrap();
        let session = &fixture["settings"][SESSION_KEY];
        let queue = &fixture["settings"][QUEUE_KEY];
        let restore = |queue: &Value, mut session: Value| {
            merge_persisted_queue(&mut session, queue)?;
            let mut state = State::default();
            restore_state(&mut state, &session)?;
            Ok::<_, String>(state)
        };
        let mut state = restore(queue, session.clone()).unwrap();
        let expected = &fixture["expectedRestore"];
        assert_eq!(state.status, expected["status"].as_str().unwrap());
        assert_eq!(state.index as u64, expected["index"].as_u64().unwrap());
        assert_eq!(json!(state.entries), expected["entryIds"]);
        assert_eq!(
            state.entries[state.index],
            expected["currentEntryId"].as_str().unwrap()
        );
        assert_eq!(
            state.queue_revision,
            expected["queueRevision"].as_u64().unwrap()
        );
        assert_eq!(state.position, expected["position"].as_f64().unwrap());
        assert_eq!(state.volume, expected["volume"].as_f64().unwrap());
        assert_eq!(state.repeat, expected["repeat"].as_str().unwrap());
        assert_eq!(state.shuffle, expected["shuffle"].as_bool().unwrap());
        assert_eq!(
            json!(state.user_queued_entry_ids()),
            expected["userQueuedEntryIds"]
        );
        assert_eq!(state.queue[0].id, state.queue[1].id);
        let original = serde_json::to_value(&state.queue[0]).unwrap();
        assert!(serde_json::to_value(state.track().unwrap())
            .unwrap()
            .get("playbackRange")
            .is_none());

        state.hydrate_selected_chapter_for_start().unwrap();
        let expected = &fixture["expectedAfterSelectedHydration"];
        let selected = serde_json::to_value(state.track().unwrap()).unwrap();
        let expected_range: burrata_core::models::PlaybackRange =
            serde_json::from_value(expected["selectedTrack"]["playbackRange"].clone()).unwrap();
        assert_eq!(
            selected["playbackRange"],
            serde_json::to_value(expected_range).unwrap()
        );
        assert_eq!(
            selected["durationSeconds"].as_f64(),
            expected["selectedTrack"]["durationSeconds"].as_f64()
        );
        assert_eq!(serde_json::to_value(&state.queue[0]).unwrap(), original);

        let checkpoint = std::cell::RefCell::new((Value::Null, Value::Null));
        persist_playback_state(
            &Mutex::new(state),
            &Mutex::new(()),
            |queue, session| {
                *checkpoint.borrow_mut() = (queue.unwrap().clone(), session.unwrap().clone());
                Ok::<_, ()>(())
            },
            || {},
        );
        let (queue_after, session_after) = checkpoint.into_inner();
        let restored = restore(&queue_after, session_after).unwrap();
        assert_eq!(json!(restored.entries), expected["entryIds"]);
        assert_eq!(
            restored.entries[restored.index],
            expected["currentEntryId"].as_str().unwrap()
        );
        assert_eq!(restored.status, "paused");
        assert_eq!(
            serde_json::to_value(restored.track().unwrap()).unwrap(),
            selected
        );
        assert_eq!(serde_json::to_value(&restored.queue[0]).unwrap(), original);

        let mut duplicate = queue.clone();
        duplicate["entryIds"] = fixture["negativeRestore"]["replaceQueueEntryIds"].clone();
        assert_eq!(
            restore(&duplicate, session.clone()).err().as_deref(),
            fixture["negativeRestore"]["expectedError"].as_str()
        );

        let mut invalid = queue.clone();
        invalid["tracks"][1]["provenance"]["chapter"] =
            fixture["negativeActivation"]["replaceSelectedLegacyChapter"].clone();
        let mut restored = restore(&invalid, session.clone()).unwrap();
        let mut picked = restored.hydrate_selected_chapter_for_start().unwrap();
        assert!(restored.track().unwrap().playback_range.is_none());
        assert_eq!(
            burrata_providers::chapter_hydration::hydrate_chapter_range(&mut picked)
                .err()
                .as_deref(),
            fixture["negativeActivation"]["expectedHydrationError"].as_str()
        );
    }

    #[test]
    fn restored_self_contained_album_contexts_survive_bootstrap_publish_and_restart() {
        let tracks = vec![
            Track {
                id: "duplicate".into(),
                asset_id: Some("asset-1".into()),
                ..Default::default()
            };
            2
        ];
        let member = crate::loudness::LoudnessAssetIdentity {
            asset_id: "asset-1".into(),
            file_hash: "a".repeat(64),
            range: crate::loudness::AudioRange::WHOLE_FILE,
        };
        let resource = crate::loudness::LoudnessResourceIdentity::album(
            vec![member.clone(), member],
            vec![0.0],
        );
        resource.validate().unwrap();
        let contexts = json!({"first": resource, "second": resource});
        let mut saved = json!({"tracks":tracks,"entryIds":["first","second"],"queueRevision":23,
                "currentEntryId":"second","index":1,"position":5.0,"volume":0.31,"repeat":"all","shuffle":true,
                "queueLoudnessContexts":contexts});
        // This is the self-contained-session branch used by PlaybackService::new:
        // no queue merge occurs before restore_state when tracks are already present.
        assert!(saved["tracks"].is_array());
        let mut restored = State::default();
        restore_state(&mut restored, &saved).unwrap();
        assert_eq!(json!(restored.loudness_queue_contexts), contexts);
        assert_eq!(
            restored.snapshot(true, true)["queueLoudnessContexts"],
            contexts
        );
        let state = Mutex::new(restored);
        let checkpoint = std::cell::RefCell::new((Value::Null, Value::Null));
        persist_playback_state(
            &state,
            &Mutex::new(()),
            |queue, session| {
                *checkpoint.borrow_mut() = (queue.unwrap().clone(), session.unwrap().clone());
                Ok::<(), ()>(())
            },
            || {},
        );
        let (queue, mut session) = checkpoint.into_inner();
        assert_eq!(queue["queueLoudnessContexts"], contexts);
        assert!(
            session.get("tracks").is_none(),
            "normal publication keeps the existing compact session format"
        );
        merge_persisted_queue(&mut session, &queue).unwrap();
        let mut restarted = State::default();
        restore_state(&mut restarted, &session).unwrap();
        assert_eq!(json!(restarted.loudness_queue_contexts), contexts);
        assert_eq!(restarted.index, 1);
        assert_eq!(restarted.position, 5.0);
        assert_eq!(restarted.status, "paused");
        // Explicit negative control reproduces the original writer's missing field.
        saved
            .as_object_mut()
            .unwrap()
            .remove("queueLoudnessContexts");
        let mut original_bug = State::default();
        restore_state(&mut original_bug, &saved).unwrap();
        assert!(original_bug.loudness_queue_contexts.is_empty());
    }

    fn source_tracks(count: usize) -> (Vec<Track>, Vec<Option<QueueSource>>) {
        let tracks: Vec<Track> = (0..count)
            .map(|i| Track {
                id: format!("track-{i}"),
                ..Track::default()
            })
            .collect();
        let sources = tracks
            .iter()
            .map(|track| {
                Some(QueueSource {
                    playlist_id: "playlist-1".into(),
                    occurrence_id: format!("occ-{}", track.id),
                })
            })
            .collect();
        (tracks, sources)
    }

    #[test]
    fn queue_sources_follow_their_occurrences_through_shuffle_and_user_queued_entries() {
        let (tracks, sources) = source_tracks(6);
        let mut state = State::default();
        state.shuffle = true;
        // A user-queued occurrence after the current one stays "Next up".
        let queued = Track {
            id: "queued".into(),
            ..Track::default()
        };
        replace_play_queue(&mut state, vec![queued.clone(), tracks[0].clone()], 0);
        let queued_entry = state.entries[0].clone();
        state.user_queued_entries.insert(queued_entry);
        replace_play_queue_with_sources(&mut state, tracks.clone(), 1, &sources);
        assert_eq!(state.queue.len(), 6);
        for (track, entry) in state.queue.iter().zip(&state.entries) {
            let source = state
                .queue_sources
                .get(entry)
                .expect("context entry has a source");
            assert_eq!(source.occurrence_id, format!("occ-{}", track.id));
            assert_eq!(source.playlist_id, "playlist-1");
        }
        let snapshot = state.snapshot(true, true);
        assert_eq!(
            snapshot["queueSource"]["occurrenceId"],
            format!("occ-{}", state.queue[state.index].id)
        );
        assert_eq!(snapshot["queueSources"].as_object().unwrap().len(), 6);
        // Dropping an occurrence drops its source.
        let removed = state.entries[2].clone();
        state.queue.remove(2);
        state.entries.remove(2);
        mark_queue_changed(&mut state);
        assert!(!state.queue_sources.contains_key(&removed));
        // A start without sources clears the previous list's sources.
        replace_play_queue(&mut state, tracks, 0);
        assert!(state.queue_sources.is_empty());
        assert!(state.snapshot(true, false)["queueSource"].is_null());
    }

    #[test]
    fn queue_sources_command_argument_is_advisory_and_length_checked() {
        let (_, sources) = source_tracks(2);
        let arg = json!(sources);
        assert_eq!(queue_sources_arg(Some(&arg), 2), sources);
        assert!(queue_sources_arg(Some(&arg), 3).is_empty());
        assert!(queue_sources_arg(None, 2).is_empty());
        let mixed = json!([{"playlistId":"p","occurrenceId":"o"}, null, {"playlistId":"","occurrenceId":"o"}, {"x":1}]);
        let parsed = queue_sources_arg(Some(&mixed), 4);
        assert_eq!(parsed.len(), 4);
        assert!(parsed[0].is_some() && parsed[1..].iter().all(Option::is_none));
    }

    #[test]
    fn queue_sources_persist_and_legacy_checkpoints_restore_without_them() {
        let (tracks, sources) = source_tracks(3);
        let mut state = State::default();
        replace_play_queue_with_sources(&mut state, tracks, 0, &sources);
        let queue = state.queue_checkpoint_value();
        assert_eq!(queue["queueSources"].as_object().unwrap().len(), 3);
        let mut session = json!({"queueRevision": state.queue_revision, "currentEntryId": state.entries[0],
            "index": 0, "position": 0.0, "volume": 0.5, "repeat": "off", "shuffle": false});
        merge_persisted_queue(&mut session, &queue).unwrap();
        let mut restored = State::default();
        restore_state(&mut restored, &session).unwrap();
        assert_eq!(restored.queue_sources, state.queue_sources);
        // Entries absent from the restored queue are dropped; a legacy checkpoint
        // has no field at all.
        session["queueSources"]["ghost"] = json!({"playlistId":"p","occurrenceId":"o"});
        let mut ghost = State::default();
        restore_state(&mut ghost, &session).unwrap();
        assert_eq!(ghost.queue_sources.len(), 3);
        session.as_object_mut().unwrap().remove("queueSources");
        let mut legacy = State::default();
        restore_state(&mut legacy, &session).unwrap();
        assert!(legacy.queue_sources.is_empty());
        // Undo puts the sources back with the queue.
        let record = capture_queue_record(&state, 0);
        let mut other = State::default();
        apply_queue_record(&mut other, record);
        assert_eq!(other.queue_sources, state.queue_sources);
    }

    #[test]
    fn checkpoint_restore_rejects_mixed_revisions_and_invalid_occurrences() {
        let queue = json!({
            "tracks": vec![Track { id: "duplicate".into(), ..Track::default() }; 2],
            "entryIds": ["first", "second"], "queueRevision": 42
        });
        for revision in [json!(41), json!(null), json!("42")] {
            let mut session = json!({"queueRevision": revision, "currentEntryId": "second"});
            assert!(merge_persisted_queue(&mut session, &queue).is_err());
        }
        let mut valid = json!({"queueRevision": 42, "currentEntryId": "second"});
        merge_persisted_queue(&mut valid, &queue).unwrap();
        for entries in [
            json!(["first"]),
            json!(["same", "same"]),
            json!(["", "second"]),
            json!([1, 2]),
            json!(null),
        ] {
            let mut invalid = valid.clone();
            invalid["entryIds"] = entries;
            let mut state = State::default();
            assert!(restore_state(&mut state, &invalid).is_err());
            assert!(state.queue.is_empty());
        }
        for current in [json!("absent"), json!(null), json!(1)] {
            let mut invalid = valid.clone();
            invalid["currentEntryId"] = current;
            assert!(restore_state(&mut State::default(), &invalid).is_err());
        }
    }

    fn queued(id: &str) -> Track {
        Track {
            id: id.into(),
            ..Track::default()
        }
    }

    fn queue_ids(state: &State) -> Vec<&str> {
        state.queue.iter().map(|track| track.id.as_str()).collect()
    }

    #[test]
    fn undo_queue_batch_uses_occurrences_and_preserves_current_playback() {
        let mut state = State::default();
        insert_queue_tracks(
            &mut state,
            vec![queued("current"), queued("same")],
            "append",
            false,
        );
        state.status = "playing".into();
        state.position = 12.;
        let at = insert_queue_tracks(
            &mut state,
            vec![queued("same"), queued("added")],
            "next",
            true,
        );
        state.queue_addition_undo = Some(QueueAdditionUndo {
            token: "batch".into(),
            created_at: Instant::now(),
            entries: state.entries[at..at + 2].iter().cloned().collect(),
        });
        insert_queue_tracks(&mut state, vec![queued("later")], "append", true);
        let claimed = Arc::new(AtomicBool::new(false));
        state.manual_fade = Some(PendingManualFade {
            index: at,
            entry: state.entries[at].clone(),
            seconds: 5,
            preparation: PreloadResolution::ManualSelection {
                startup_deadline: tokio::time::Instant::now() + Duration::from_secs(20),
                soft_deadline: tokio::time::Instant::now() + Duration::from_secs(4),
            },
            claimed: claimed.clone(),
            replacement: None,
        });

        assert!(undo_queue_addition(&mut state, "wrong").is_err());
        assert!(!claimed.load(Ordering::Acquire));
        claimed.store(true, Ordering::Release);
        let entries = state.entries.clone();
        assert_eq!(
            undo_queue_addition(&mut state, "batch").unwrap_err(),
            "Wait for the current playback transition before undoing the queue change"
        );
        assert_eq!(state.entries, entries);
        assert!(state.manual_fade.is_some());
        assert!(state.queue_addition_undo.is_some());
        claimed.store(false, Ordering::Release);
        assert!(undo_queue_addition(&mut state, "batch").unwrap());
        assert!(claimed.load(Ordering::Acquire));
        assert!(state.manual_fade.is_none());
        assert_eq!(queue_ids(&state), ["current", "later", "same"]);
        assert_eq!(state.position, 12.);
        assert_eq!(state.status, "playing");
        assert_eq!(state.index, 0);
        assert!(state.queue_addition_undo.is_none());
    }

    #[test]
    fn expired_queue_addition_undo_leaves_active_playback_unchanged() {
        let Some(created_at) = Instant::now().checked_sub(QUEUE_UNDO_TTL + Duration::from_secs(1))
        else {
            // Some platform clocks cannot represent an instant before boot.
            return;
        };
        let mut state = State::default();
        insert_queue_tracks(&mut state, vec![queued("current")], "append", false);
        state.status = "playing".into();
        state.position = 12.;
        let at = insert_queue_tracks(
            &mut state,
            vec![queued("added"), queued("next")],
            "append",
            true,
        );
        state.queue_addition_undo = Some(QueueAdditionUndo {
            token: "expired".into(),
            created_at,
            entries: state.entries[at..at + 2].iter().cloned().collect(),
        });
        let entries = state.entries.clone();
        let user_queued_entries = state.user_queued_entries.clone();
        let revision = state.queue_revision;
        let generation = state.generation;

        assert!(state.snapshot_page(true, 0, 3)["queueUndo"].is_null());
        assert_eq!(
            undo_queue_addition(&mut state, "expired").unwrap_err(),
            "This queue change can no longer be undone"
        );
        assert_eq!(queue_ids(&state), ["current", "added", "next"]);
        assert_eq!(state.entries, entries);
        assert_eq!(state.user_queued_entries, user_queued_entries);
        assert_eq!(state.queue_revision, revision);
        assert_eq!(state.generation, generation);
        assert_eq!(state.index, 0);
        assert_eq!(state.status, "playing");
        assert_eq!(state.position, 12.);

        state.queue_addition_undo.as_mut().unwrap().created_at = Instant::now();
        assert!(undo_queue_addition(&mut state, "expired").unwrap());
        assert_eq!(queue_ids(&state), ["current"]);
        assert_eq!(state.index, 0);
        assert_eq!(state.status, "playing");
        assert_eq!(state.position, 12.);
    }

    #[test]
    fn undo_queue_batch_keeps_the_next_surviving_idle_selection() {
        let mut state = State::default();
        insert_queue_tracks(
            &mut state,
            vec![queued("one"), queued("two"), queued("a"), queued("b")],
            "append",
            false,
        );
        state.index = 1;
        state.queue_addition_undo = Some(QueueAdditionUndo {
            token: "batch".into(),
            created_at: Instant::now(),
            entries: state.entries[..2].iter().cloned().collect(),
        });

        assert!(undo_queue_addition(&mut state, "batch").unwrap());
        assert_eq!(queue_ids(&state), ["a", "b"]);
        assert_eq!(state.index, 0);
    }

    #[test]
    fn starting_a_list_keeps_unplayed_user_queued_tracks_next_up() {
        let mut state = State::default();
        replace_play_queue(
            &mut state,
            vec![queued("a1"), queued("a2"), queued("a3")],
            0,
        );
        // "Play next" goes to the top of Next up; "Add to queue" after it.
        insert_queue_tracks(&mut state, vec![queued("x")], "append", true);
        insert_queue_tracks(&mut state, vec![queued("y")], "append", true);
        insert_queue_tracks(&mut state, vec![queued("w")], "next", true);
        // Context additions keep their old positions.
        insert_queue_tracks(&mut state, vec![queued("c")], "append", false);
        assert_eq!(queue_ids(&state), ["a1", "w", "x", "y", "a2", "a3", "c"]);
        // The paged snapshot automation reads names Next up on its page.
        let page = state.snapshot_page(true, 0, 3);
        assert_eq!(
            page["queueUserQueuedEntryIds"],
            json!([state.entries[1], state.entries[2]])
        );
        assert_eq!(
            state.snapshot_page(true, 4, 3)["queueUserQueuedEntryIds"],
            json!([])
        );
        let kept_entry = state.entries[2].clone();
        state.status = "playing".into();
        // Start track 2 of another list: its context replaces A only.
        let list = vec![queued("b1"), queued("b2"), queued("b3")];
        PlaybackSelection {
            manifest_id: None,
            manifest_lease: None,
            manifest_shuffle: false,
            tracks: list,
            candidate: None,
            album_context: None,
            context_name: Some("Road trip".into()),
            sources: Vec::new(),
        }
        .activate(&mut state, 1, None, false);
        assert_eq!(queue_ids(&state), ["b1", "b2", "w", "x", "y", "b3"]);
        assert_eq!(state.index, 1);
        assert_eq!(
            state.entries[3], kept_entry,
            "kept occurrences keep their identity"
        );
        assert_eq!(
            state.user_queued_entry_ids().len(),
            3,
            "only the kept occurrences are user-queued"
        );
        assert_eq!(state.queue_context_name.as_deref(), Some("Road trip"));
        let snapshot = state.snapshot(true, true);
        assert_eq!(
            snapshot["queueUserQueuedEntryIds"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(snapshot["queueContextName"], "Road trip");
        // Fewer than five upcoming context occurrences were dropped: no Undo.
        assert!(snapshot["queueUndo"].is_null());
        // Once a user-queued occurrence has played it is not carried forward.
        state.index = 2;
        replace_play_queue(&mut state, vec![queued("d1")], 0);
        assert_eq!(queue_ids(&state), ["d1", "x", "y"]);
    }

    #[test]
    fn paused_restore_of_a_live_radio_entry_never_resolves() {
        let mut state = State::default();
        let mut radio = queued("radio0");
        radio.provider = "radio".into();
        replace_play_queue(&mut state, vec![radio], 0);
        state.status = "playing".into();
        assert!(defer_paused_radio_restore(&mut state, true));
        assert_eq!(state.status, "stopped");
        assert!(!defer_paused_radio_restore(&mut state, false));
        replace_play_queue(&mut state, vec![queued("plain0")], 0);
        assert!(!defer_paused_radio_restore(&mut state, true));
    }

    #[test]
    fn queue_snapshot_round_trips_non_library_entries_and_is_multi_use() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("snapshot.sqlite")).unwrap();
        let mut state = State::default();
        replace_play_queue(&mut state, vec![queued("a0"), queued("a1")], 1);
        let autoplay = Track {
            id: "yt-autoplay-1".into(),
            provider: "youtube".into(),
            provider_id: "abc123".into(),
            provenance: json!({"autoplay": {"source": "youtubeMix", "seed": "abc000"}}),
            ..Track::default()
        };
        state.queue.push(autoplay.clone());
        state.entries.push("autoplay-entry".into());
        insert_queue_tracks(&mut state, vec![queued("next")], "next", true);
        state.queue_context_name = Some("Mix".into());
        state.status = "paused".into();
        state.position = 12.5;
        state.shuffle = false;
        state.repeat = "all".into();
        let queue_before = state.queue.clone();
        let entries_before = state.entries.clone();
        let user_before = state.user_queued_entries.clone();
        let info = take_queue_snapshot(&mut state).unwrap();
        assert_eq!(info["queueTotal"], 4);
        assert_eq!(info["currentIndex"], 1);
        assert_eq!(info["position"], 12.5);
        assert_eq!(info["paused"], true);
        assert!(info["createdAt"].as_u64().is_some());
        let id = info["snapshotId"].as_str().unwrap().to_owned();
        assert!(!info.to_string().contains("yt-autoplay-1"));

        for round in 0..2 {
            // Change everything the snapshot covers.
            replace_play_queue(&mut state, vec![queued("z0")], 0);
            state.position = 3.;
            state.status = "playing".into();
            state.shuffle = true;
            state.repeat = "off".into();
            state.queue_context_name = None;
            let (position, paused) =
                restore_queue_snapshot_state(&mut state, &store, &id, None).unwrap();
            assert_eq!(position, 12.5, "round {round}");
            assert!(paused);
            assert_eq!(state.queue, queue_before);
            assert_eq!(state.queue[3].provenance, autoplay.provenance);
            assert_eq!(state.entries, entries_before);
            assert_eq!(state.user_queued_entries, user_before);
            assert_eq!(state.index, 1);
            assert_eq!(state.position, 12.5);
            assert_eq!(state.repeat, "all");
            assert!(!state.shuffle);
            assert_eq!(state.queue_context_name.as_deref(), Some("Mix"));
            assert_eq!(state.queue_snapshots.len(), 1, "snapshot is not consumed");
        }

        // The restore itself is undoable: it offers the replaced queue.
        state.user_queued_entries.clear();
        replace_play_queue(&mut state, vec![queued("q0"), queued("q1")], 0);
        let (_, paused) =
            restore_queue_snapshot_state(&mut state, &store, &id, Some(true)).unwrap();
        assert!(!paused, "resume=true overrides the saved paused state");
        let token = state.snapshot(true, false)["queueUndo"]["token"]
            .as_str()
            .unwrap()
            .to_owned();
        restore_queue_undo(&mut state, &store, &token).unwrap();
        assert_eq!(queue_ids(&state), ["q0", "q1"]);

        assert!(restore_queue_snapshot_state(&mut state, &store, "missing", None).is_err());
        assert_eq!(
            queue_ids(&state),
            ["q0", "q1"],
            "unknown ID changes nothing"
        );
    }

    #[test]
    fn queue_snapshots_keep_only_the_latest_few_and_refuse_an_empty_queue() {
        let mut state = State::default();
        assert!(take_queue_snapshot(&mut state).is_err());
        replace_play_queue(&mut state, vec![queued("a")], 0);
        let ids = (0..MAX_QUEUE_SNAPSHOTS + 2)
            .map(|_| {
                take_queue_snapshot(&mut state).unwrap()["snapshotId"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(state.queue_snapshots.len(), MAX_QUEUE_SNAPSHOTS);
        assert!(check_queue_snapshot(&state, &ids[0]).is_err());
        assert!(check_queue_snapshot(&state, ids.last().unwrap()).is_ok());
    }

    #[test]
    fn large_replacement_offers_an_exact_undo() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::open_test_store(&directory.path().join("undo.sqlite")).unwrap();
        let mut state = State::default();
        let long = (0..8).map(|i| queued(&format!("a{i}"))).collect::<Vec<_>>();
        replace_play_queue(&mut state, long, 1);
        insert_queue_tracks(&mut state, vec![queued("x")], "append", true);
        state.queue_context_name = Some("Album A".into());
        state.status = "playing".into();
        state.position = 42.5;
        let before_tracks = queue_ids(&state)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let before_entries = state.entries.clone();
        let before_user = state.user_queued_entries.clone();
        // a2..a7 (6 occurrences) are dropped; the queued x is kept.
        PlaybackSelection {
            manifest_id: None,
            manifest_lease: None,
            manifest_shuffle: false,
            tracks: vec![queued("b1"), queued("a3")],
            candidate: None,
            album_context: None,
            context_name: Some("Search".into()),
            sources: Vec::new(),
        }
        .activate(&mut state, 0, None, false);
        assert_eq!(queue_ids(&state), ["b1", "x", "a3"]);
        let snapshot = state.snapshot(true, false);
        // a3 is still in the new queue, so five are counted as dropped.
        assert_eq!(snapshot["queueUndo"]["droppedCount"], 5);
        assert_eq!(snapshot["queueUndo"]["contextName"], "Album A");
        let token = snapshot["queueUndo"]["token"].as_str().unwrap().to_owned();
        assert!(restore_queue_undo(&mut state, &store, "wrong").is_err());
        assert_eq!(
            restore_queue_undo(&mut state, &store, &token).unwrap(),
            42.5
        );
        assert_eq!(
            queue_ids(&state),
            before_tracks.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert_eq!(state.entries, before_entries);
        assert_eq!(state.user_queued_entries, before_user);
        assert_eq!(state.index, 1);
        assert_eq!(state.position, 42.5);
        assert_eq!(state.queue_context_name.as_deref(), Some("Album A"));
        assert!(state.snapshot(true, false)["queueUndo"].is_null());
        assert!(
            restore_queue_undo(&mut state, &store, &token).is_err(),
            "undo is single-use"
        );
    }

    #[test]
    fn queue_origin_survives_checkpoint_restore_and_legacy_queues_are_context() {
        let mut state = State::default();
        replace_play_queue(&mut state, vec![queued("a1"), queued("a2")], 0);
        insert_queue_tracks(&mut state, vec![queued("x")], "next", true);
        state.queue_context_name = Some("Liked Songs".into());
        let (queue, session) = state.backup_checkpoint_values();
        assert_eq!(queue["userQueuedEntryIds"], json!([state.entries[1]]));
        let mut saved = session.clone();
        merge_persisted_queue(&mut saved, &queue).unwrap();
        let mut restored = State::default();
        restore_state(&mut restored, &saved).unwrap();
        assert_eq!(queue_ids(&restored), ["a1", "x", "a2"]);
        assert_eq!(restored.user_queued_entry_ids(), [&state.entries[1]]);
        assert_eq!(restored.queue_context_name.as_deref(), Some("Liked Songs"));
        // A stored queue without origins (older versions) is all context.
        let mut legacy_queue = queue.clone();
        legacy_queue
            .as_object_mut()
            .unwrap()
            .remove("userQueuedEntryIds");
        legacy_queue.as_object_mut().unwrap().remove("contextName");
        let mut legacy = session;
        merge_persisted_queue(&mut legacy, &legacy_queue).unwrap();
        let mut restored = State::default();
        restore_state(&mut restored, &legacy).unwrap();
        assert!(restored.user_queued_entries.is_empty());
        assert!(restored.queue_context_name.is_none());
        // Unknown IDs in a stored origin list are ignored.
        let mut tampered = queue;
        tampered["userQueuedEntryIds"] = json!(["missing", 7]);
        let mut saved = state.backup_checkpoint_values().1;
        merge_persisted_queue(&mut saved, &tampered).unwrap();
        let mut restored = State::default();
        restore_state(&mut restored, &saved).unwrap();
        assert!(restored.user_queued_entries.is_empty());
    }

    #[test]
    fn checkpoint_restore_accepts_legacy_split_queue_and_session() {
        let queue = json!({"tracks": [Track { id: "legacy".into(), ..Track::default() }]});
        let mut session = json!({"index": 0, "position": 8., "finished": true});
        merge_persisted_queue(&mut session, &queue).unwrap();
        let mut restored = State::default();
        restore_state(&mut restored, &session).unwrap();
        assert_eq!(restored.status, "ended");
        assert_eq!(restored.position, 8.);
        assert_eq!(restored.track().unwrap().id, "legacy");
        assert_eq!(restored.entries.len(), 1);
    }

    #[test]
    fn youtube_caption_is_repaired_when_restoring_the_native_queue() {
        let url = "https://www.youtube.com/watch?v=LSHM_bkSYQI";
        let id = "youtube:LSHM_bkSYQI";
        let legacy = Track {
            id: id.into(),
            provider: "youtube".into(),
            provider_id: "LSHM_bkSYQI".into(),
            source_url: url.into(),
            artist: "No Viviré".into(),
            title: "Gipsy Kings".into(),
            provenance: json!({
                "sourceKind": "audioSearch",
                "artistSource": "inferred_from_title",
                "weakFields": {"artist": true, "title": true},
                "audioCandidate": {
                    "provider": "youtube", "id": id, "url": url,
                    "title": "No Viviré - Gipsy Kings"
                }
            }),
            ..Track::default()
        };
        let mut manual = legacy.clone();
        manual.provenance["manualFields"] = json!({"artist": true, "title": true});
        let saved = json!({
            "tracks": [legacy, manual],
            "entryIds": ["first", "second"],
            "currentEntryId": "first",
            "queueRevision": 7
        });
        let mut restored = State::default();
        restore_state(&mut restored, &saved).unwrap();
        assert_eq!(restored.entries, ["first", "second"]);
        assert_eq!(restored.queue_revision, 7);
        assert_eq!(restored.queue[0].title, "No Viviré - Gipsy Kings");
        assert!(restored.queue[0].artist.is_empty());
        assert_eq!(restored.queue[1].artist, "No Viviré");
        assert_eq!(restored.queue[1].title, "Gipsy Kings");
    }

    fn radio_test_station() -> burrata_providers::radio::RadioStation {
        serde_json::from_value(json!({"id":"station-1","name":"Test FM","streamUrl":"https://radio.example/stream","sourceUrl":"https://radio.example/"})).unwrap()
    }
    fn radio_test_metadata(
        title: &str,
        art: Option<&str>,
    ) -> burrata_providers::radio::RadioTrackMetadata {
        burrata_providers::radio::RadioTrackMetadata {
            identifiers: None,
            station_id: "station-1".into(),
            artist: "Artist Name".into(),
            title: title.into(),
            album: None,
            year: None,
            artwork_url: art.map(str::to_owned),
            source_url: String::new(),
            observed_at: None,
            metadata_confidence: "station".into(),
        }
    }

    #[test]
    fn recognized_artwork_survives_repeated_same_song_station_events() {
        let station = radio_test_station();
        let mut recognized = radio_test_metadata("Current Song", Some("https://img.example/c.jpg"));
        recognized.album = Some("The Album".into());
        recognized.identifiers = Some(Default::default());
        recognized.metadata_confidence = "SongRec fingerprint".into();
        let first = radio_now_for_event(&Value::Null, &station, &recognized, Some("occ-1"));
        let bare = radio_test_metadata("current  SONG", None);
        let again = radio_now_for_event(&first, &station, &bare, Some("occ-1"));
        assert_eq!(again["metadata"]["artworkUrl"], "https://img.example/c.jpg");
        assert_eq!(again["metadata"]["album"], "The Album");
        assert!(again["metadata"]["identifiers"].is_object());
        assert_eq!(
            again["metadata"]["metadataConfidence"],
            "SongRec fingerprint"
        );
        assert_eq!(again["occurrenceId"], "occ-1");
        assert_eq!(again["track"]["artworkUrl"], "https://img.example/c.jpg");
    }

    #[test]
    fn an_airing_keeps_its_cover_until_a_conflicting_recording() {
        let station = radio_test_station();
        let mut song = radio_test_metadata("Current Song", Some("first"));
        song.identifiers.get_or_insert_with(Default::default).isrc = Some("USAAA0000001".into());
        let (mut rows, mut identity, mut occurrence) = (vec![], None, None);
        let mut event = |prev: &Value, song: &burrata_providers::radio::RadioTrackMetadata| {
            let id = update_radio_queue_occurrence(
                &mut rows,
                &mut identity,
                &mut occurrence,
                "session",
                &station,
                Some(song),
            );
            radio_now_for_event(prev, &station, song, id.as_deref())
        };
        let first = event(&Value::Null, &song);
        song.artwork_url = Some("second".into());
        let again = event(&first, &song);
        assert_eq!(again["metadata"]["artworkUrl"], "first");
        song.artwork_url = None;
        song.identifiers.as_mut().unwrap().isrc = Some("USAAA0000002".into());
        let next = event(&again, &song);
        assert_ne!(again["occurrenceId"], next["occurrenceId"]);
        assert!(next["metadata"]["artworkUrl"].is_null());
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn different_musical_keys_get_separate_queue_entries_and_covers() {
        let station = radio_test_station();
        let (mut rows, mut identity, mut occurrence) = (vec![], None, None);
        let mut now = Value::Null;
        for song in [
            radio_test_metadata("Prelude in C Major", Some("first")),
            radio_test_metadata("Prelude in C# Major", None),
        ] {
            let id = update_radio_queue_occurrence(
                &mut rows,
                &mut identity,
                &mut occurrence,
                "session",
                &station,
                Some(&song),
            );
            now = radio_now_for_event(&now, &station, &song, id.as_deref());
        }
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0]["occurrenceId"], rows[1]["occurrenceId"]);
        assert_eq!(now["title"], "Prelude in C# Major");
        assert!(now["metadata"]["artworkUrl"].is_null());
    }

    #[test]
    fn new_radio_song_does_not_inherit_previous_cover() {
        let station = radio_test_station();
        let first = radio_now_for_event(
            &Value::Null,
            &station,
            &radio_test_metadata("Song A", Some("https://img.example/a.jpg")),
            None,
        );
        let next =
            radio_now_for_event(&first, &station, &radio_test_metadata("Song B", None), None);
        assert!(next["metadata"]["artworkUrl"].is_null());
        assert!(next["track"]["artworkUrl"].is_null());
    }

    #[test]
    fn recognition_adds_artwork_to_already_current_radio_song() {
        let station = radio_test_station();
        let first = radio_now_for_event(
            &Value::Null,
            &station,
            &radio_test_metadata("Current Song", None),
            Some("occ"),
        );
        assert!(first["metadata"]["artworkUrl"].is_null());
        let mut recognized = radio_test_metadata("Current Song", Some("https://img.example/c.jpg"));
        recognized.album = Some("The Album".into());
        let after = radio_now_for_event(&first, &station, &recognized, Some("occ"));
        assert_eq!(after["metadata"]["artworkUrl"], "https://img.example/c.jpg");
        assert_eq!(after["metadata"]["album"], "The Album");
    }

    #[test]
    fn metadata_regression_icy_timeout_repeat_and_empty_tag_reach_display() {
        let station = radio_test_station();
        let mut state = State::default();
        state.station = Some(station.clone());
        let start = Instant::now();
        let url = "https://img.example/a.jpg";
        for (seconds, read) in [
            (0, Ok(Some(radio_test_metadata("Song", Some(url))))),
            (30, Err("timed out".into())),
            (40, Ok(Some(radio_test_metadata("Song", None)))),
            (41, Ok(None)),
        ] {
            let response =
                burrata_providers::radio::RadioMetadata::from_icy_read(&station.id, read);
            let (reported, _, failed) = crate::playback_radio::station_report(Ok(response));
            assert_eq!(failed, seconds == 30);
            update_radio_display(
                &mut state,
                &station,
                reported.as_ref(),
                Some("a"),
                failed,
                start + Duration::from_secs(seconds),
            );
            if seconds == 41 {
                assert!(state.radio_now.is_null());
            } else {
                assert_eq!(state.radio_now["track"]["artworkUrl"], url);
            }
        }
    }

    #[test]
    fn metadata_regression_radio_gap_preserves_only_the_current_airing() {
        let station = radio_test_station();
        let mut state = State::default();
        state.station = Some(station.clone());
        let generation = state.generation;
        let start = Instant::now();
        let song = radio_test_metadata("The Perfect Drug", None);
        let repeat = radio_test_metadata("THE  Perfect Drug", None);
        let url = "https://cdn-images.dzcdn.net/c.jpg";
        update_radio_display(&mut state, &station, Some(&song), Some("a"), false, start);
        let (id, artist, title) = radio_song_artwork_lookup_target(&mut state).unwrap();
        update_radio_display(&mut state, &station, Some(&repeat), Some("a"), false, start);
        assert!(apply_looked_up_radio_artwork(
            &mut state, generation, &id, &artist, &title, url
        ));
        update_radio_display(
            &mut state,
            &station,
            None,
            Some("a"),
            true,
            start + Duration::from_secs(30),
        );
        assert_eq!(state.radio_now["track"]["artworkUrl"], url);
        update_radio_display(
            &mut state,
            &station,
            None,
            Some("a"),
            true,
            start + Duration::from_secs(60),
        );
        assert!(state.radio_now.is_null());
        update_radio_display(
            &mut state,
            &station,
            Some(&song),
            Some("a"),
            false,
            start + Duration::from_secs(90),
        );
        assert_eq!(state.radio_now["track"]["artworkUrl"], url);
        assert!(radio_song_artwork_lookup_target(&mut state).is_none());
        update_radio_display(
            &mut state,
            &station,
            None,
            Some("a"),
            false,
            start + Duration::from_secs(91),
        );
        assert!(state.radio_now.is_null());
        update_radio_display(
            &mut state,
            &station,
            Some(&song),
            Some("a"),
            false,
            start + Duration::from_secs(92),
        );
        assert!(radio_song_artwork_lookup_target(&mut state).is_some());
    }

    #[test]
    fn looked_up_radio_cover_applies_only_to_the_same_song_and_playback() {
        let station = radio_test_station();
        let mut state = State::default();
        state.station = Some(station.clone());
        state.generation = 4;
        state.radio_now = radio_now_for_event(
            &Value::Null,
            &station,
            &radio_test_metadata("Current Song", None),
            Some("occ-1"),
        );
        let url = "https://cdn-images.dzcdn.net/c.jpg";
        let target = radio_song_artwork_lookup_target(&mut state).unwrap();
        assert_eq!(target.0, "occ-1");
        assert!(
            radio_song_artwork_lookup_target(&mut state).is_none(),
            "once per song"
        );
        let (_, artist, title) = target;
        assert!(!apply_looked_up_radio_artwork(
            &mut state, 3, "occ-1", &artist, &title, url
        ));
        assert!(!apply_looked_up_radio_artwork(
            &mut state, 4, "occ-2", &artist, &title, url
        ));
        assert!(!apply_looked_up_radio_artwork(
            &mut state, 4, "occ-1", &artist, "Other", url
        ));
        assert!(!apply_looked_up_radio_artwork(
            &mut state,
            4,
            "occ-1",
            &artist,
            &title,
            "http://x/c.jpg"
        ));
        assert!(state.radio_now["metadata"]["artworkUrl"].is_null());
        assert!(apply_looked_up_radio_artwork(
            &mut state, 4, "occ-1", &artist, &title, url
        ));
        assert_eq!(state.radio_now["metadata"]["artworkUrl"], url);
        assert_eq!(state.radio_now["track"]["artworkUrl"], url);
        assert_eq!(state.radio_now["occurrenceId"], "occ-1");
        // A later bare event for the same song keeps it (Fix A).
        let again = radio_now_for_event(
            &state.radio_now,
            &station,
            &radio_test_metadata("Current Song", None),
            Some("occ-1"),
        );
        assert_eq!(again["metadata"]["artworkUrl"], url);
        // Never replaces an existing cover.
        assert!(!apply_looked_up_radio_artwork(
            &mut state,
            4,
            "occ-1",
            &artist,
            &title,
            "https://cdn-images.dzcdn.net/d.jpg"
        ));
    }

    #[test]
    fn radio_paradise_and_covered_songs_start_no_lookup() {
        let mut station = radio_test_station();
        let mut state = State::default();
        station.provider = Some("radio_paradise".into());
        state.station = Some(station.clone());
        state.radio_now = radio_now_for_event(
            &Value::Null,
            &station,
            &radio_test_metadata("S", None),
            Some("o"),
        );
        assert!(radio_song_artwork_lookup_target(&mut state).is_none());
        state.station = Some(radio_test_station());
        state.radio_now = radio_now_for_event(
            &Value::Null,
            &radio_test_station(),
            &radio_test_metadata("S", Some("https://img.example/a.jpg")),
            Some("o"),
        );
        assert!(radio_song_artwork_lookup_target(&mut state).is_none());
    }

    #[test]
    fn server_cover_is_shown_for_the_matching_server_track_only() {
        let mut state = State::default();
        state.queue.push(Track {
            id: "jellyfin:acct.abc".into(),
            provider: "jellyfin".into(),
            title: "Please Please Please".into(),
            ..Default::default()
        });
        let none = state.snapshot(true, false);
        assert!(none["track"]["artworkUrl"].is_null());
        state.server_artwork = Some(("jellyfin:other".into(), Some("/cache/other.jpg".into())));
        assert!(state.snapshot(true, false)["track"]["artworkFilePath"].is_null());
        // A recorded miss shows nothing, leaving the cover finder to run.
        state.server_artwork = Some(("jellyfin:acct.abc".into(), None));
        assert!(state.snapshot(true, false)["track"]["artworkUrl"].is_null());
        state.server_artwork = Some(("jellyfin:acct.abc".into(), Some("/cache/cover.jpg".into())));
        let hit = state.snapshot(true, false);
        assert_eq!(hit["track"]["artworkFilePath"], "/cache/cover.jpg");
        #[cfg(unix)]
        assert_eq!(hit["track"]["artworkUrl"], "file:///cache/cover.jpg");
        assert!(!hit.to_string().contains("api_key"));
        // An explicit artwork URL on the track is never replaced.
        state.queue[0].artwork_url = Some("https://example.com/own.jpg".into());
        let own = state.snapshot(true, false);
        assert_eq!(own["track"]["artworkUrl"], "https://example.com/own.jpg");
    }

    #[test]
    fn radio_snapshot_rejects_a_clock_for_another_version() {
        let mut state = State::default();
        state.queue.push(Track::default());
        state.status = "playing".into();
        state.radio_now =
            json!({"artist":"A","title":"Song (Live)","metadata":{"identifiers":{"shazamId":"1"}}});
        state.radio_lyrics = (
            state.generation,
            json!({"artist":"A","title":"Song (Live)","shazamId":"1","durationSeconds":180,"clock":{"position":1}}),
        );
        assert_eq!(state.snapshot(true, false)["radioLyrics"]["shazamId"], "1");
        state.radio_now["metadata"]["identifiers"]["shazamId"] = json!("2");
        assert!(state.snapshot(true, false)["radioLyrics"].is_null());
        state.radio_now["metadata"] = json!({});
        state.radio_now["title"] = json!("Song (Radio Edit)");
        assert!(state.snapshot(true, false)["radioLyrics"].is_null());
    }

    #[test]
    fn candidate_artwork_is_shared_with_system_controls_without_reusing_an_old_cover() {
        let mut state = State::default();
        state.queue.push(Track {
            id: "track-a".into(),
            title: "Track A".into(),
            ..Default::default()
        });
        state.candidate = Some(Candidate {
            artwork_url: Some("https://example.com/a.jpg".into()),
            ..Default::default()
        });
        state.artwork_cache = Some(("https://example.com/a.jpg".into(), "/cache/a.jpg".into()));
        let snapshot = state.snapshot(true, false);
        assert_eq!(snapshot["track"]["artworkUrl"], "https://example.com/a.jpg");
        assert_eq!(snapshot["track"]["artworkFilePath"], "/cache/a.jpg");
        state.radio_now = json!({"title":"Next song", "artist":"Artist", "metadata":{"artworkUrl":"https://example.com/b.jpg"}});
        let next = state.snapshot(true, false);
        assert_eq!(next["track"]["artworkUrl"], "https://example.com/b.jpg");
        assert!(next["track"]["artworkFilePath"].is_null());

        state.radio_now = Value::Null;
        state.candidate = Some(Candidate {
            id: "youtube:esG4gK-pieA".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=esG4gK-pieA".into(),
            ..Default::default()
        });
        assert_eq!(
            state.snapshot(true, false)["track"]["artworkUrl"],
            "https://i.ytimg.com/vi/esG4gK-pieA/hqdefault.jpg"
        );
        state.candidate.as_mut().unwrap().url = "https://youtu.be/OilHAe6Os3o".into();
        assert!(state.snapshot(true, false)["track"]["artworkUrl"].is_null());
    }

    #[test]
    fn signed_urls_do_not_escape_failure_message() {
        assert!(
            !clean_error("failed https://googlevideo.com/a?pot=private /home/user/file")
                .contains("private")
        );
    }
    #[test]
    fn public_failure_message_redacts_credentials_and_all_source_path_forms() {
        let raw = r"HTTP 403 audio decoder failed https://private.invalid/?token=url-secret file:///tmp/file-secret C:\private\windows-secret \\server\share\unc-secret /home/private/unix-secret token=token-secret cookie=cookie-secret api_key=api-secret Authorization: Bearer bearer-secret";
        let cleaned = clean_error(raw);
        assert!(cleaned.starts_with("HTTP 403 audio decoder failed"));
        for secret in [
            "private.invalid",
            "url-secret",
            "file-secret",
            "windows-secret",
            "unc-secret",
            "unix-secret",
            "token-secret",
            "cookie-secret",
            "api-secret",
            "bearer-secret",
        ] {
            assert!(
                !cleaned.contains(secret),
                "public failure exposed {secret}: {cleaned}"
            );
        }
        assert_eq!(
            burrata_core::playback_failure::classify(&cleaned),
            burrata_core::playback_failure::classify(raw)
        );
        assert!(clean_error(&"x".repeat(400)).chars().count() <= 250);
    }

    #[test]
    fn playback_values_default_only_when_omitted_and_reject_invalid_json() {
        assert_eq!(positive(None, 0.8).unwrap(), 0.8);
        assert_eq!(positive(Some(&json!(0.5)), 0.8).unwrap(), 0.5);
        for invalid in [json!(null), json!("0.5"), json!(true), json!(-0.1)] {
            assert!(positive(Some(&invalid), 0.8).is_err());
        }
    }
    #[test]
    fn manual_radio_identification_matches_the_current_station_song() {
        let station = radio_test_station();
        let mut tag = radio_test_metadata("CURRENT SONG", None);
        tag.artist = " artist   name ".into();
        let current = radio_now_for_event(&Value::Null, &station, &tag, Some("occ"));
        let mut identified = radio_test_metadata("Current Song", None);
        assert!(matching_radio_metadata(&current, &identified).is_some());
        identified.title.push_str(" (LP Version)");
        assert!(matching_radio_metadata(&current, &identified).is_some());
        let published = radio_now_for_event(&current, &station, &identified, Some("occ"));
        assert_eq!(published["artist"], current["artist"]);
        assert_eq!(published["title"], current["title"]);
        assert_eq!(published["track"]["id"], current["track"]["id"]);
        identified.station_id = "station-2".into();
        assert!(matching_radio_metadata(&current, &identified).is_none());
    }

    #[test]
    fn radio_occurrences_survive_metadata_gaps_and_coalesce_producers() {
        let station = burrata_providers::radio::RadioStation {
            id: "station-1".into(),
            name: "Test FM".into(),
            stream_url: String::new(),
            source_url: String::new(),
            provider: None,
            country: None,
            tags: None,
            homepage_url: None,
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: false,
        };
        let metadata = |title: &str| burrata_providers::radio::RadioTrackMetadata {
            identifiers: None,
            station_id: station.id.clone(),
            artist: "Artist".into(),
            title: title.into(),
            album: None,
            year: None,
            artwork_url: None,
            source_url: String::new(),
            observed_at: None,
            metadata_confidence: "station metadata".into(),
        };
        let a = metadata("A");
        let b = metadata("B");
        let mut rows = Vec::new();
        let mut identity = None;
        let mut occurrence = None;

        let first_a = update_radio_queue_occurrence(
            &mut rows,
            &mut identity,
            &mut occurrence,
            "session-1",
            &station,
            Some(&a),
        );
        assert_eq!(
            update_radio_queue_occurrence(
                &mut rows,
                &mut identity,
                &mut occurrence,
                "session-1",
                &station,
                None,
            ),
            first_a
        );
        assert_eq!(
            update_radio_queue_occurrence(
                &mut rows,
                &mut identity,
                &mut occurrence,
                "session-1",
                &station,
                Some(&a),
            ),
            first_a
        );
        // Manual recognition and the worker report the same current song through
        // the same state owner, so their producer boundary adds no second row.
        assert_eq!(
            update_radio_queue_occurrence(
                &mut rows,
                &mut identity,
                &mut occurrence,
                "session-1",
                &station,
                Some(&a),
            ),
            first_a
        );
        assert_eq!(rows.len(), 1);

        let second = update_radio_queue_occurrence(
            &mut rows,
            &mut identity,
            &mut occurrence,
            "session-1",
            &station,
            Some(&b),
        );
        let repeated_a = update_radio_queue_occurrence(
            &mut rows,
            &mut identity,
            &mut occurrence,
            "session-1",
            &station,
            Some(&a),
        );
        assert_ne!(first_a, second);
        assert_ne!(first_a, repeated_a);
        assert_eq!(rows.len(), 3);

        // A true station restart clears the session-owned occurrence state.
        rows.clear();
        identity = None;
        occurrence = None;
        let restarted = update_radio_queue_occurrence(
            &mut rows,
            &mut identity,
            &mut occurrence,
            "session-2",
            &station,
            Some(&a),
        );
        assert_ne!(first_a, restarted);
        assert_eq!(rows[0]["sessionId"], "session-2");
    }

    #[test]
    fn native_radio_now_playing_embeds_the_canonical_radio_song_track() {
        let station = burrata_providers::radio::RadioStation {
            id: "station-1".into(),
            name: "Test FM".into(),
            stream_url: "https://radio.example/live".into(),
            source_url: "https://radio.example".into(),
            provider: None,
            country: None,
            tags: None,
            homepage_url: Some("https://radio.example".into()),
            favicon_url: None,
            bitrate_kbps: None,
            codec: None,
            language: None,
            is_custom: false,
        };
        let metadata = burrata_providers::radio::RadioTrackMetadata {
            identifiers: Some(burrata_core::recording_identity::RecognitionIdentifiers {
                isrc: Some("us-abc-23-12345".into()),
                shazam_id: Some("123456".into()),
                apple_music_url: None,
            }),
            station_id: station.id.clone(),
            artist: "Artist Name".into(),
            title: "Current Song".into(),
            album: Some("Test Album".into()),
            year: Some("2024".into()),
            artwork_url: Some("https://radio.example/cover.jpg".into()),
            source_url: String::new(),
            observed_at: Some("2026-11-02T12:00:00Z".into()),
            metadata_confidence: "SongRec fingerprint".into(),
        };

        let now_playing = radio_now_playing_snapshot_value(&station, &metadata);
        let canonical = crate::playback_history::radio_song_track(&station, &metadata);
        assert_eq!(now_playing["id"], canonical.id);
        assert_eq!(
            now_playing["track"],
            serde_json::to_value(&canonical).unwrap()
        );
        assert_eq!(now_playing["track"]["provider"], "radio_song");
        assert_eq!(now_playing["track"]["providerId"], canonical.provider_id);
        assert_eq!(now_playing["track"]["isrc"], "USABC2312345");
        assert_eq!(now_playing["track"]["sourceUrl"], "");
        assert_eq!(
            now_playing["track"]["provenance"]["sourceKind"],
            "radioSong"
        );
        assert_eq!(
            now_playing["track"]["provenance"]["recognitionIdentifiers"]["shazamId"],
            "123456"
        );
        assert!(now_playing["track"]["provenance"]["radioStreamUrl"].is_null());
        assert!(now_playing["track"]["provenance"]["stationId"].is_null());
    }
    #[test]
    fn native_sort_values_match_shared_normalization_fixtures() {
        let fixtures: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/track-sort-conformance.json"
        ))
        .unwrap();
        let cases = &fixtures["sortNormalizationCases"];
        for case in cases["numeric"].as_array().unwrap() {
            let value = &case["value"];
            let actual = numeric_sort_value(value);
            assert_eq!(actual.is_some(), case["valid"].as_bool().unwrap(), "{case}");
            if let (Some(TrackSortValue::Number(actual)), Some(expected)) =
                (actual, case["expected"].as_f64())
            {
                assert_eq!(actual, expected, "{case}");
            }
        }
        for case in cases["camelot"].as_array().unwrap() {
            assert_eq!(
                camelot_sort_value(case["value"].as_str().unwrap()).is_some(),
                case["valid"].as_bool().unwrap(),
                "{case}"
            );
        }
        for case in cases["dates"].as_array().unwrap() {
            let actual = date_sort_value(case["value"].as_str());
            assert_eq!(actual.is_some(), case["valid"].as_bool().unwrap(), "{case}");
            if let (Some(TrackSortValue::Number(actual)), Some(expected)) =
                (actual, case["expected"].as_i64())
            {
                assert_eq!(actual, expected as f64, "{case}");
            }
        }
    }
    #[test]
    fn persistence_serializes_snapshot_through_write_against_newer_save() {
        use std::sync::mpsc;
        let mut initial = State::default();
        initial.queue = vec![Track {
            id: "old".into(),
            ..Track::default()
        }];
        initial.entries = vec!["old-entry".into()];
        initial.queue_revision = 1;
        let state = Arc::new(Mutex::new(initial));
        let persistence = Arc::new(Mutex::new(()));
        let disk = Arc::new(Mutex::new(
            std::collections::BTreeMap::<String, Value>::new(),
        ));
        let (snapped_tx, snapped_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (newer_tx, newer_rx) = mpsc::channel();
        let old_state = state.clone();
        let old_persistence = persistence.clone();
        let old_disk = disk.clone();
        let older = std::thread::spawn(move || {
            persist_playback_state(
                &old_state,
                &old_persistence,
                |queue, session| {
                    let mut disk = old_disk.lock().unwrap();
                    if let Some(queue) = queue {
                        disk.insert(QUEUE_KEY.into(), queue.clone());
                    }
                    if let Some(session) = session {
                        disk.insert(SESSION_KEY.into(), session.clone());
                    }
                    Ok::<(), ()>(())
                },
                || {
                    // This deterministic invariant fails if serialization is removed or
                    // moved below the snapshot hook; no scheduling delay is required.
                    let held = old_persistence.try_lock().is_err();
                    let state_released = old_state.try_lock().is_ok();
                    snapped_tx.send((held, state_released)).unwrap();
                    release_rx.recv().unwrap();
                },
            );
        });
        let (held, state_released) = snapped_rx.recv().unwrap();
        if !held || !state_released {
            release_tx.send(()).unwrap();
            older.join().unwrap();
            panic!("persistence lock must span snapshot and writes; state lock must be released");
        }
        {
            let mut current = state.lock().unwrap();
            current.queue = vec![
                Track {
                    id: "new-0".into(),
                    ..Track::default()
                },
                Track {
                    id: "new-1".into(),
                    ..Track::default()
                },
            ];
            current.entries = vec!["new-entry-0".into(), "new-entry-1".into()];
            current.queue_revision = 2;
            current.index = 1;
        }
        let new_state = state.clone();
        let new_persistence = persistence.clone();
        let new_disk = disk.clone();
        let newer = std::thread::spawn(move || {
            newer_tx.send(()).unwrap();
            persist_playback_state(
                &new_state,
                &new_persistence,
                |queue, session| {
                    let mut disk = new_disk.lock().unwrap();
                    if let Some(queue) = queue {
                        disk.insert(QUEUE_KEY.into(), queue.clone());
                    }
                    if let Some(session) = session {
                        disk.insert(SESSION_KEY.into(), session.clone());
                    }
                    Ok::<(), ()>(())
                },
                || {},
            );
        });
        newer_rx.recv().unwrap();
        release_tx.send(()).unwrap();
        older.join().unwrap();
        newer.join().unwrap();
        let saved = disk.lock().unwrap();
        assert_eq!(saved[QUEUE_KEY]["tracks"][0]["id"], "new-0");
        assert_eq!(saved[SESSION_KEY]["index"], 1);
        assert_eq!(
            saved[QUEUE_KEY]["entryIds"],
            json!(["new-entry-0", "new-entry-1"])
        );
        assert_eq!(saved[SESSION_KEY]["currentEntryId"], "new-entry-1");
        assert_eq!(
            saved[QUEUE_KEY]["queueRevision"],
            saved[SESSION_KEY]["queueRevision"]
        );
        let current = state.lock().unwrap();
        assert_eq!(current.persisted_queue_revision, Some(2));
        assert_eq!(
            current.persisted_session.as_ref(),
            Some(&persisted_session_key(&current))
        );
    }

    #[test]
    fn persistence_write_failure_keeps_failed_values_retryable() {
        let state = Mutex::new(State::default());
        let persistence = Mutex::new(());
        let writes = std::cell::RefCell::new(Vec::new());
        persist_playback_state(
            &state,
            &persistence,
            |queue, session| {
                writes.borrow_mut().push((queue.cloned(), session.cloned()));
                Err::<(), ()>(())
            },
            || {},
        );
        assert_eq!(writes.borrow().len(), 1);
        assert!(writes.borrow()[0].0.is_some());
        assert!(writes.borrow()[0].1.is_some());
        assert!(state.lock().unwrap().persisted_queue_revision.is_none());
        assert!(state.lock().unwrap().persisted_session.is_none());
        writes.borrow_mut().clear();
        persist_playback_state(
            &state,
            &persistence,
            |queue, session| {
                writes.borrow_mut().push((queue.cloned(), session.cloned()));
                Err::<(), ()>(())
            },
            || {},
        );
        assert_eq!(writes.borrow().len(), 1);
        assert!(writes.borrow()[0].0.is_some());
        assert!(writes.borrow()[0].1.is_some());
        assert!(state.lock().unwrap().persisted_queue_revision.is_none());
        assert!(state.lock().unwrap().persisted_session.is_none());
        writes.borrow_mut().clear();
        persist_playback_state(
            &state,
            &persistence,
            |queue, session| {
                writes.borrow_mut().push((queue.cloned(), session.cloned()));
                Ok::<(), ()>(())
            },
            || {},
        );
        assert_eq!(writes.borrow().len(), 1);
        assert!(writes.borrow()[0].0.is_some());
        assert!(writes.borrow()[0].1.is_some());
        assert!(state.lock().unwrap().persisted_queue_revision.is_some());
        assert!(state.lock().unwrap().persisted_session.is_some());
        writes.borrow_mut().clear();
        state.lock().unwrap().position = 1.;
        persist_playback_state(
            &state,
            &persistence,
            |queue, session| {
                writes.borrow_mut().push((queue.cloned(), session.cloned()));
                Ok::<(), ()>(())
            },
            || {},
        );
        assert_eq!(writes.borrow().len(), 1);
        assert!(writes.borrow()[0].0.is_none());
        assert!(writes.borrow()[0].1.is_some());
    }
}

#[cfg(test)]
mod reliability_policy_tests {
    use super::*;
    #[test]
    fn configured_start_seek_and_recovery_budgets_are_absolute() {
        let now = Instant::now();
        let mut state = State::default();
        state.startup_budget = Duration::from_secs(45);
        state.request_started = now;
        assert_eq!(restart_deadline(&state), now + Duration::from_secs(45));
        state.first_audio_ms = Some(300);
        state.candidate = Some(Candidate::default());
        let recovery_deadline = now + Duration::from_secs(7);
        state.recovery_deadline = Some(recovery_deadline);
        assert_eq!(restart_deadline(&state), recovery_deadline);
        state.recovery = 1;
        assert!(can_retry_failed_stream(&state, "network connection reset"));
        assert_eq!(restart_deadline(&state), recovery_deadline);
        state.recovery_deadline = Some(now - Duration::from_millis(1));
        assert!(!can_retry_failed_stream(&state, "network connection reset"));
        state.seek_requested = Some(now);
        assert_eq!(restart_deadline(&state), now + Duration::from_secs(45));
    }
    #[tokio::test]
    async fn mi_gente_startup_rescue_keeps_waiter_and_original_deadline() {
        let mut state = State::default();
        state.queue.push(Track {
            provider: "beatport".into(),
            id: "beatport:30573340".into(),
            local_availability: "missing".into(),
            ..Track::default()
        });
        state.entries.push("mi-gente-occurrence".into());
        state.operation_id = Some("native-mi-gente".into());
        state.generation = 3;
        state.status = "resolving".into();
        state.request_started = Instant::now() - Duration::from_secs(12);
        state.startup_budget = Duration::from_secs(20);
        let original_deadline = restart_deadline(&state);
        let original = state.snapshot(true, false);
        let (sender, updates) = watch::channel(original.clone());

        let trigger = RecoveryTrigger::SourceResolution;
        let settings = burrata_core::models::Settings::default();
        assert!(can_rescue_startup_source(
            &state,
            &settings,
            "Playback startup timed out",
            trigger
        ));
        assert!(claim_recovery_failure_generation(&mut state, 3));
        assert!(!claim_recovery_failure_generation(&mut state, 3));
        begin_startup_source_rescue(&mut state, trigger);
        state.generation += 1;
        bind_startup_rescue_generation(&mut state);
        assert_eq!(state.recovery, 0);
        assert_eq!(restart_deadline(&state), original_deadline);
        assert!(!can_rescue_startup_source(
            &state,
            &settings,
            "Playback startup timed out",
            trigger
        ));

        let resolving = state.snapshot(true, false);
        assert!(automation_start_still_owned(&original, &resolving, None));
        assert!(deadline_failure_for_active_operation(&state, 3, None).is_none());
        assert_eq!(
            deadline_failure_for_active_operation(&state, 4, None),
            Some("Playback startup timed out")
        );
        state.status = "buffering".into();
        assert_eq!(
            deadline_failure_for_active_operation(&state, 4, None),
            Some(burrata_core::playback_failure::STARTUP_BUFFERING_TIMEOUT)
        );

        let mut new_play = resolving.clone();
        new_play["diagnostics"]["operationId"] = json!("native-next");
        assert!(!automation_start_still_owned(&original, &new_play, None));
        let (_replacement_sender, replacement_updates) = watch::channel(new_play);
        assert_eq!(
            wait_for_automation_start(replacement_updates, original.clone())
                .await
                .unwrap_err(),
            "Playback request was superseded"
        );
        let mut new_seek = resolving.clone();
        new_seek["seekSerial"] = json!(1);
        assert!(!automation_start_still_owned(&original, &new_seek, None));

        state.status = "playing".into();
        sender.send_replace(state.snapshot(true, false));
        assert_eq!(
            wait_for_automation_start(updates, original.clone())
                .await
                .unwrap()["generation"],
            4
        );

        state.status = "failed".into();
        state.message = "Playback startup timed out".into();
        let (_sender, updates) = watch::channel(state.snapshot(true, false));
        assert_eq!(
            wait_for_automation_start(updates, original)
                .await
                .unwrap_err(),
            "Playback startup timed out"
        );
    }

    #[test]
    fn loading_is_told_apart_from_a_pause() {
        let mut state = State::default();
        for (status, pause_when_ready, wanted) in [
            ("playing", false, true),
            ("resolving", false, true),
            ("buffering", false, true),
            // A seek or a source change while paused loads, but stays paused.
            ("resolving", true, false),
            ("buffering", true, false),
            ("paused", false, false),
            ("stopped", false, false),
            ("idle", false, false),
            ("ended", false, false),
            ("failed", false, false),
        ] {
            state.status = status.into();
            state.pause_when_ready = pause_when_ready;
            let snapshot = state.snapshot(true, false);
            assert_eq!(snapshot["playWhenReady"], json!(wanted), "{status}");
            assert_eq!(snapshot["paused"], json!(status != "playing"), "{status}");
        }
    }

    #[test]
    fn a_longer_context_asks_for_new_local_beats_once() {
        let grid = |version| {
            serde_json::from_value::<burrata_core::analysis_model::BeatGridMeasurement>(json!({
                "firstBeatMs": 0.0, "beatsPerBar": 4, "downbeatConfidence": 0.0,
                "beatCount": 3, "sections": [], "beatDeltasMs": [500, 500],
                "method": burrata_core::analysis_model::BeatGridMeasurement::MODEL,
                "version": version,
            }))
            .unwrap()
        };
        let now = Instant::now();
        let mut slot = LocalBeats::default();
        slot.asset = "asset".into();
        slot.version = ("bytes".into(), None);
        assert!(slot.matches_audio("asset", &("bytes".into(), None)));
        assert!(!slot.matches_audio("asset", &("bytes".into(), Some(1))));
        assert!(!slot.matches_audio("asset", &("replacement".into(), None)));
        assert!(!slot.serves(600));
        slot.finish(Some(grid(2)), 600, now);
        assert!(slot.serves(600));
        // A failed upgrade keeps the beats and waits.
        slot.finish(None, 1000, now);
        assert_eq!(slot.grid.as_ref().unwrap().model_frames(), Some(600));
        assert!(slot.retry_after.is_some());
        assert_eq!(slot.asked, 600);
        // Whatever the analysis could reach for the longer context is final.
        slot.finish(Some(grid(2)), 1000, now);
        assert!(slot.serves(1000));
        slot.finish(Some(grid(3)), 1000, now);
        assert!(slot.serves(1000) && slot.serves(600));
    }

    #[test]
    fn mi_gente_owned_pre_audio_transport_refresh_keeps_pcm_gate() {
        let mut state = State::default();
        state.generation = 3;
        let primary = Instant::now() + Duration::from_secs(11);
        let absolute = primary + Duration::from_secs(9);
        assert_eq!(startup_pcm_deadline(&state, 3, absolute), None);
        state.startup_primary_deadline.set(primary.into()).unwrap();
        assert_eq!(startup_pcm_deadline(&state, 3, absolute), Some(primary));

        state.generation = 4;
        state.recovery = 1;
        assert_eq!(startup_pcm_deadline(&state, 4, absolute), Some(absolute));
        assert_eq!(startup_pcm_deadline(&state, 3, absolute), None);

        state.explicit_source = true;
        assert_eq!(startup_pcm_deadline(&state, 4, absolute), None);
        state.explicit_source = false;
        state.seek_requested = Some(primary);
        assert_eq!(startup_pcm_deadline(&state, 4, absolute), None);
        state.seek_requested = None;
        state.first_audio_ms = Some(200);
        assert_eq!(startup_pcm_deadline(&state, 4, absolute), None);
    }

    #[test]
    fn mi_gente_startup_rescue_is_closed_at_the_first_audio_deadline() {
        let mut state = State::default();
        state.queue.push(Track {
            provider: "beatport".into(),
            ..Track::default()
        });
        state.request_started = Instant::now() - Duration::from_secs(20);
        state.startup_budget = Duration::from_secs(20);
        let settings = burrata_core::models::Settings::default();
        assert!(!can_rescue_startup_source(
            &state,
            &settings,
            "Playback startup timed out",
            RecoveryTrigger::SourceResolution,
        ));
    }

    #[test]
    fn startup_failure_rescues_once_with_remaining_sources_instead_of_skipping() {
        let settings = burrata_core::models::Settings::default();
        let mut state = State::default();
        state.queue = vec![Track {
            id: "spotify:abc".into(),
            provider: "spotify".into(),
            ..Track::default()
        }];
        let trigger = RecoveryTrigger::SourceResolution;
        let lossy_file = burrata_providers::playback_sources::lower_quality_refusal("mp3");
        for message in [
            lossy_file.as_str(),
            "Playback startup timed out",
            burrata_core::playback_failure::STARTUP_BUFFERING_TIMEOUT,
            "Audio source access was denied; refresh or choose another source",
            "Monochrome audio transport timeout failed",
        ] {
            assert!(
                can_rescue_startup_source(&state, &settings, message, trigger),
                "{message}"
            );
        }
        for message in [
            "Cancelled",
            "Audio source storage operation failed",
            "Audio output device failed",
        ] {
            assert!(
                !can_rescue_startup_source(&state, &settings, message, trigger),
                "{message}"
            );
        }
        // A completed recording verdict is final unless a provider search was cut short.
        let rejected = burrata_providers::playback_sources::SOURCE_NO_RESULTS;
        assert!(!can_rescue_startup_source(
            &state, &settings, rejected, trigger
        ));
        state.failure_attempt_generation = Some(state.generation);
        state.failure_provider_attempts.push(
            burrata_core::playback_failure::ProviderAttemptSummary {
                probe_role: None,
                provider: burrata_core::playback_failure::PlaybackProvider::Soundcloud,
                phase: burrata_core::playback_failure::ProviderAttemptPhase::Search,
                stage: burrata_core::playback_failure::FailureStage::Resolver,
                category: burrata_core::playback_failure::FailureCategory::Timeout,
                retryable: true,
                observed_elapsed_ms: 8026,
                phase_elapsed_ms: Some(8005),
                http_status: None,
            },
        );
        assert!(can_rescue_startup_source(
            &state, &settings, rejected, trigger
        ));
        // Not after first audio, not for pinned sources, and only once.
        assert!(!can_rescue_startup_source(
            &state,
            &settings,
            "Playback startup timed out",
            RecoveryTrigger::OutputFailed
        ));
        state.explicit_source = true;
        assert!(!can_rescue_startup_source(
            &state,
            &settings,
            "Playback startup timed out",
            trigger
        ));
        state.explicit_source = false;
        state.first_audio_ms = Some(10);
        assert!(!can_rescue_startup_source(
            &state,
            &settings,
            "Playback startup timed out",
            trigger
        ));
        state.first_audio_ms = None;
        state.startup_source_rescue = true;
        assert!(!can_rescue_startup_source(
            &state,
            &settings,
            "Playback startup timed out",
            trigger
        ));

        for id in ["youtube:a", "soundcloud:b", "youtube:c", "soundcloud:b"] {
            let (provider, _) = id.split_once(':').unwrap();
            remember_startup_failed_source(&mut state, provider, id);
        }
        let excluded = startup_rescue_exclusions(&state);
        assert_eq!(excluded.len(), 2);
        assert_eq!(excluded[0].id, "youtube:c");
        assert_eq!(excluded[1].id, "soundcloud:b");
        assert!(burrata_providers::playback_sources::validate_failed_candidates(&excluded).is_ok());
        state.startup_source_rescue = false;
        assert!(startup_rescue_exclusions(&state).is_empty());
    }
    #[test]
    fn explicit_youtube_video_refreshes_in_place_with_bounded_backoff() {
        let settings = burrata_core::models::Settings::default();
        let concert = Track {
            id: "youtube:_l1DbqVacBc".into(),
            provider: "youtube".into(),
            provider_id: "_l1DbqVacBc".into(),
            ..Track::default()
        };
        assert!(explicit_youtube_video(&concert));
        assert!(!recovery_can_replace_source(2, false, &concert, &settings));
        assert!(!recovery_should_replace_source(
            2, false, &concert, &settings, true, 0
        ));
        assert!(!recurring_stall_requires_terminal_failure(
            RecurringStallDecision::ReplaceSource,
            &concert,
            true,
            Some(&settings),
            false,
            false,
        ));
        assert_eq!(
            explicit_youtube_recovery_backoff(1, &concert),
            Duration::ZERO
        );
        assert_eq!(
            explicit_youtube_recovery_backoff(2, &concert),
            Duration::from_secs(1)
        );
        assert_eq!(
            explicit_youtube_recovery_backoff(3, &concert),
            Duration::from_secs(2)
        );
        assert_eq!(
            explicit_youtube_recovery_backoff(9, &concert),
            Duration::from_secs(4)
        );

        let mut state = State::default();
        state.queue = vec![concert.clone()];
        state.candidate = Some(Candidate {
            id: concert.id.clone(),
            provider: "youtube".into(),
            ..Candidate::default()
        });
        state.first_audio_ms = Some(900);
        let stall = "Native HTTP audio stream ended before the recording finished";
        for attempt in 0..EXPLICIT_YOUTUBE_MAX_RECOVERY_ATTEMPTS {
            state.recovery = attempt;
            assert!(
                can_retry_failed_stream_at_stage(&state, stall, true),
                "{attempt}"
            );
        }
        state.recovery = EXPLICIT_YOUTUBE_MAX_RECOVERY_ATTEMPTS;
        assert!(!can_retry_failed_stream_at_stage(&state, stall, true));
        // Before first audio and for other tracks the shared limit applies.
        state.first_audio_ms = None;
        assert_eq!(
            max_recovery_attempts(&state),
            burrata_core::playback_policy::MAX_RECOVERY_ATTEMPTS
        );
        let search_result = Track {
            id: "spotify:abc".into(),
            provider: "spotify".into(),
            ..Track::default()
        };
        assert!(!explicit_youtube_video(&search_result));
        assert_eq!(
            explicit_youtube_recovery_backoff(3, &search_result),
            Duration::ZERO
        );
    }
    #[test]
    fn recovery_replaces_only_automatic_unpinned_sources_after_a_refresh() {
        let settings = burrata_core::models::Settings::default();
        let mut track = Track {
            provider: "spotify".into(),
            ..Track::default()
        };
        assert!(!recovery_can_replace_source(1, false, &track, &settings));
        assert!(recovery_can_replace_source(2, false, &track, &settings));
        assert!(!recovery_can_replace_source(2, true, &track, &settings));
        track.provider = "youtube".into();
        assert!(recovery_can_replace_source(2, false, &track, &settings));
        track.provenance = json!({"explicitSourceLock":true});
        assert!(!recovery_can_replace_source(2, false, &track, &settings));
        track.provider = "spotify".into();
        track.provenance = json!({});
        track.local_path = Some("fixture.flac".into());
        assert!(!recovery_can_replace_source(2, false, &track, &settings));
    }
    #[test]
    fn recurring_locked_source_stops_after_the_pair_but_radio_and_seek_can_recover() {
        let settings = burrata_core::models::Settings::default();
        let pinned = Track {
            provider: "youtube".into(),
            provenance: json!({"explicitSourceLock":true}),
            ..Track::default()
        };
        let implicit_youtube = Track {
            provider: "youtube".into(),
            ..Track::default()
        };
        let automatic = Track {
            provider: "spotify".into(),
            ..Track::default()
        };
        let pair = RecurringStallDecision::ReplaceSource;
        assert!(!recurring_stall_requires_terminal_failure(
            pair,
            &implicit_youtube,
            false,
            Some(&settings),
            false,
            false
        ));
        assert!(recurring_stall_requires_terminal_failure(
            pair,
            &pinned,
            false,
            Some(&settings),
            false,
            false
        ));
        assert!(recurring_stall_requires_terminal_failure(
            pair,
            &automatic,
            true,
            Some(&settings),
            false,
            false
        ));
        assert!(!recurring_stall_requires_terminal_failure(
            pair,
            &automatic,
            false,
            Some(&settings),
            false,
            false
        ));
        assert!(!recurring_stall_requires_terminal_failure(
            pair,
            &pinned,
            false,
            Some(&settings),
            true,
            false
        ));
        assert!(!recurring_stall_requires_terminal_failure(
            pair,
            &pinned,
            false,
            Some(&settings),
            false,
            true
        ));
        assert!(!recurring_stall_requires_terminal_failure(
            RecurringStallDecision::NoRepeatedStall,
            &pinned,
            false,
            Some(&settings),
            false,
            false,
        ));
    }
    #[test]
    fn recurring_native_stall_requests_one_bounded_unpinned_source_swap() {
        let now = Instant::now();
        let mut state = State::default();
        state.queue = vec![Track {
            id: "track-a".into(),
            ..Track::default()
        }];
        state.candidate = Some(Candidate {
            provider: "spotify".into(),
            id: "spotify:recording-a".into(),
            ..Candidate::default()
        });
        assert_eq!(
            record_recurring_transport_stall(&mut state, now),
            RecurringStallDecision::NoRepeatedStall
        );
        assert_eq!(
            record_recurring_transport_stall(&mut state, now + Duration::from_secs(91)),
            RecurringStallDecision::NoRepeatedStall
        );
        assert_eq!(state.recurring_source_swaps, 0);

        assert_eq!(
            record_recurring_transport_stall(&mut state, now + Duration::from_secs(92)),
            RecurringStallDecision::ReplaceSource
        );
        state.recurring_source_swaps += 1; // Replacement accepted by the existing pin gate.
        assert_eq!(state.recurring_source_swaps, 1);
        assert!(state.recent_stall.is_none());
        // A consumed pair cannot retrigger on a duplicate failure event.
        assert_eq!(
            record_recurring_transport_stall(&mut state, now + Duration::from_secs(93)),
            RecurringStallDecision::NoRepeatedStall
        );
        assert_eq!(
            record_recurring_transport_stall(&mut state, now + Duration::from_secs(94)),
            RecurringStallDecision::ReplaceSource
        );
        state.recurring_source_swaps += 1;
        assert_eq!(state.recurring_source_swaps, MAX_RECURRING_SOURCE_SWAPS);
        assert_eq!(
            record_recurring_transport_stall(&mut state, now + Duration::from_secs(95)),
            RecurringStallDecision::NoRepeatedStall
        );
        assert_eq!(
            record_recurring_transport_stall(&mut state, now + Duration::from_secs(96)),
            RecurringStallDecision::Exhausted
        );
        assert_eq!(state.recurring_source_swaps, MAX_RECURRING_SOURCE_SWAPS);
    }
    #[test]
    fn recurring_native_stall_replacement_respects_pinned_and_healthy_reset_gates() {
        let settings = burrata_core::models::Settings::default();
        let mut unpinned = Track {
            provider: "spotify".into(),
            ..Track::default()
        };
        let pinned = Track {
            provider: "youtube".into(),
            provenance: json!({"explicitSourceLock":true}),
            ..Track::default()
        };
        let implicit_youtube = Track {
            provider: "youtube".into(),
            ..Track::default()
        };
        assert!(recovery_should_replace_source(
            1, false, &unpinned, &settings, true, 0
        ));
        assert!(!recovery_should_replace_source(
            1, true, &unpinned, &settings, true, 0
        ));
        assert!(!recovery_should_replace_source(
            1, false, &pinned, &settings, true, 0
        ));
        assert!(recovery_should_replace_source(
            1,
            false,
            &implicit_youtube,
            &settings,
            true,
            0
        ));
        assert!(!recovery_should_replace_source(
            2,
            false,
            &unpinned,
            &settings,
            false,
            MAX_RECURRING_SOURCE_SWAPS
        ));

        let now = Instant::now();
        let baseline = Some((now, 120.0, 8));
        assert!(!native_recovery_output_is_healthy(
            baseline,
            now + Duration::from_secs(59),
            180.0,
            8
        ));
        assert!(native_recovery_output_is_healthy(
            baseline,
            now + Duration::from_secs(60),
            180.0,
            8
        ));
        assert!(
            !native_recovery_output_is_healthy(baseline, now + Duration::from_secs(600), 180.0, 9),
            "seek serial changes invalidate the uninterrupted output clock"
        );
        assert!(
            !native_recovery_output_is_healthy(None, now + Duration::from_secs(600), 999.0, 8),
            "pause and buffering clear the clock"
        );

        unpinned.provider = "catalog".into();
        assert!(recovery_should_replace_source(
            1, false, &unpinned, &settings, true, 0
        ));
        assert!(!recovery_should_replace_source(
            1,
            false,
            &unpinned,
            &settings,
            true,
            MAX_RECURRING_SOURCE_SWAPS
        ));
    }
    #[test]
    fn native_recurring_history_counts_transport_stalls_but_not_output_or_resolver_failures() {
        assert!(failure_counts_as_native_transport_stall(
            RecoveryTrigger::SteadyBufferingTimeout,
            "Audio stalled for five seconds"
        ));
        assert!(failure_counts_as_native_transport_stall(
            RecoveryTrigger::PrematureEnded,
            "Audio stream ended before the recording finished"
        ));
        assert!(failure_counts_as_native_transport_stall(
            RecoveryTrigger::OutputFailed,
            "Audio source access was denied (HTTP 403)"
        ));
        assert!(!failure_counts_as_native_transport_stall(
            RecoveryTrigger::OutputFailed,
            "The audio decoder failed"
        ));
        assert!(!failure_counts_as_native_transport_stall(
            RecoveryTrigger::SourceResolution,
            "Network connection reset"
        ));
    }
    #[test]
    fn native_recovery_claims_each_failure_generation_only_once() {
        let mut state = State::default();
        state.generation = 12;
        assert!(claim_recovery_failure_generation(&mut state, 12));
        assert!(!claim_recovery_failure_generation(&mut state, 12));
        state.generation = 13;
        assert!(!claim_recovery_failure_generation(&mut state, 12));
        assert!(claim_recovery_failure_generation(&mut state, 13));
    }
    #[test]
    fn recurring_source_exclusions_keep_only_the_last_two_distinct_candidate_ids() {
        let mut state = State::default();
        for id in ["monochrome:one", "youtube:two", "soundcloud:three"] {
            let (provider, _) = id.split_once(':').unwrap();
            remember_failed_recurring_candidate(
                &mut state,
                &Candidate {
                    provider: provider.into(),
                    id: id.into(),
                    ..Candidate::default()
                },
            );
        }
        remember_failed_recurring_candidate(
            &mut state,
            &Candidate {
                provider: "soundcloud".into(),
                id: "soundcloud:three".into(),
                ..Candidate::default()
            },
        );
        assert_eq!(
            state.failed_recurring_candidates,
            vec![
                ("youtube".into(), "youtube:two".into()),
                ("soundcloud".into(), "soundcloud:three".into()),
            ]
        );
    }
    #[test]
    fn source_http_denials_do_not_discard_recordings() {
        for error in [
            "HTTP 403 unavailable",
            "HTTP 404 unavailable",
            "HTTP 410 unavailable",
            "HTTP 429 unavailable",
        ] {
            assert!(!should_skip_failed_track(error), "{error}");
        }
        assert!(should_skip_failed_track(
            burrata_providers::playback_sources::SOURCE_NO_RESULTS
        ));
    }
}

#[cfg(test)]
mod upcoming_identity_preparation_tests {
    use super::*;
    use burrata_providers::playback_sources::PlaybackDeadline;
    struct Dropped(Arc<AtomicBool>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    #[tokio::test]
    async fn queue_identity_and_raw_search_are_polled_concurrently() {
        let (_stop, cancel) = watch::channel(false);
        let (raw_started, raw_seen) = tokio::sync::oneshot::channel();
        let (identity_started, identity_seen) = tokio::sync::oneshot::channel();
        let raw = async move {
            raw_started.send(()).unwrap();
            identity_seen.await.unwrap();
            Ok(3)
        };
        let identity = async move {
            raw_seen.await.unwrap();
            identity_started.send(()).unwrap();
        };
        assert_eq!(
            finish_upcoming_preparation(
                cancel,
                PlaybackDeadline::after(Duration::from_secs(1)),
                raw,
                identity
            )
            .await
            .unwrap(),
            3
        );
    }
    #[tokio::test]
    async fn queue_identity_and_search_share_one_absolute_deadline_and_drop_both() {
        let (_stop, cancel) = watch::channel(false);
        let raw_dropped = Arc::new(AtomicBool::new(false));
        let identity_dropped = Arc::new(AtomicBool::new(false));
        let raw = {
            let dropped = raw_dropped.clone();
            async move {
                let _drop = Dropped(dropped);
                std::future::pending::<Result<usize, String>>().await
            }
        };
        let identity = {
            let dropped = identity_dropped.clone();
            async move {
                let _drop = Dropped(dropped);
                std::future::pending::<()>().await
            }
        };
        let error = finish_upcoming_preparation(
            cancel,
            PlaybackDeadline::after(Duration::from_millis(20)),
            raw,
            identity,
        )
        .await
        .unwrap_err();
        assert!(error.contains("deadline"));
        assert!(raw_dropped.load(Ordering::SeqCst));
        assert!(identity_dropped.load(Ordering::SeqCst));
    }
    #[tokio::test]
    async fn cancellation_fences_a_ready_result_and_drops_identity_waiter() {
        let (stop, cancel) = watch::channel(false);
        let identity_dropped = Arc::new(AtomicBool::new(false));
        let identity = {
            let dropped = identity_dropped.clone();
            async move {
                let _drop = Dropped(dropped);
                std::future::pending::<()>().await
            }
        };
        let raw = async move {
            stop.send_replace(true);
            Ok(3)
        };
        assert_eq!(
            finish_upcoming_preparation(
                cancel,
                PlaybackDeadline::after(Duration::from_secs(1)),
                raw,
                identity
            )
            .await
            .unwrap_err(),
            "Cancelled"
        );
        assert!(identity_dropped.load(Ordering::SeqCst));
    }
    #[tokio::test]
    async fn expired_or_cancelled_queue_preparation_does_not_poll_any_work() {
        let (stop, cancel) = watch::channel(true);
        let raw = async {
            panic!("cancelled preparation polled raw search");
            #[allow(unreachable_code)]
            Ok(0)
        };
        let identity = async {
            panic!("cancelled preparation polled identity");
        };
        assert_eq!(
            finish_upcoming_preparation(
                cancel.clone(),
                PlaybackDeadline::after(Duration::from_secs(1)),
                raw,
                identity
            )
            .await
            .unwrap_err(),
            "Cancelled"
        );
        stop.send_replace(false);
        let expired = PlaybackDeadline::at(tokio::time::Instant::now() - Duration::from_millis(1));
        let raw = async {
            panic!("expired preparation polled raw search");
            #[allow(unreachable_code)]
            Ok(0)
        };
        let identity = async {
            panic!("expired preparation polled identity");
        };
        assert!(finish_upcoming_preparation(cancel, expired, raw, identity)
            .await
            .unwrap_err()
            .contains("deadline"));
    }
}

#[cfg(test)]
mod engine_switch_checkpoint_tests {
    use super::*;
    /// A store of its own; it is empty, so nothing in it is a saved station.
    fn store() -> (
        tempfile::TempDir,
        std::sync::Arc<burrata_store::storage::Store>,
    ) {
        let data = tempfile::tempdir().unwrap();
        let store = crate::storage_open::open_store(&data.path().join("library.sqlite")).unwrap();
        (data, std::sync::Arc::new(store))
    }
    #[test]
    fn native_migration_skips_the_locked_path_for_an_installed_native_session() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("burrata.sqlite");
        let store = crate::open_test_store(&path).unwrap();
        store
            .save_playback_checkpoint_and_engine(None, None, Some(&json!("native")))
            .unwrap();
        drop(store);

        // A new service reads the marker from the installed database once.
        let store = crate::open_test_store(&path).unwrap();
        let pending =
            AtomicBool::new(crate::native_session_migration::needs_legacy_session(&store).unwrap());
        let commands = tokio::sync::Mutex::new(());
        let _command_guard = commands.try_lock().unwrap();
        let persistence = Mutex::new(());
        let _persistence_guard = persistence.lock().unwrap();
        let snapshot = json!({"engine": "native"});
        let result = store
            .with_backup_connection(|_| {
                futures_util::FutureExt::now_or_never(migrate_only_if_pending(
                    &pending,
                    || snapshot.clone(),
                    async {
                        let _command = commands.lock().await;
                        let _persistence = persistence.lock().unwrap();
                        let _ = crate::native_session_migration::needs_legacy_session(&store)?;
                        unreachable!("installed native playback must skip migration");
                    },
                ))
                .expect("native snapshot waited for migration locks")
            })
            .unwrap();
        assert_eq!(result, snapshot);
    }

    #[test]
    fn switch_checkpoint_rejects_missing_identity_and_invalid_position() {
        let saved = json!({"tracks":[],"entryIds":[],"queueRevision":7,"currentEntryId":null,"position":22.0,"volume":0.8,"repeat":"all","shuffle":false});
        let (queue, session) = engine_switch_checkpoint(&saved, &store().1).unwrap();
        assert_eq!(queue["queueRevision"], session["queueRevision"]);
        assert_eq!(session["position"], 22.0);
        assert_eq!(session["finished"], false);
        for field in [
            "entryIds",
            "queueRevision",
            "position",
            "volume",
            "repeat",
            "shuffle",
        ] {
            let mut invalid = saved.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(
                engine_switch_checkpoint(&invalid, &store().1).is_err(),
                "{field}"
            );
        }
        let mut invalid = saved.clone();
        invalid["position"] = json!(-1);
        assert!(engine_switch_checkpoint(&invalid, &store().1).is_err());
    }
}
